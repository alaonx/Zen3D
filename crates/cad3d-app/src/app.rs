use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cad3d_core::bvh::{PickHit, ScenePicker};
use cad3d_core::diff::{DiffAlignMode, DiffStats, compute_3d_diff};
use cad3d_core::measure::{
    PairMeasurement, SingleElementInfo, inspect_single_hit, measure_pair_hits,
};
use cad3d_core::occt_ffi::{OcctKernelStatus, occt_kernel_status};
use cad3d_core::scene::{
    MATERIAL_PRESETS, SceneDocument, UnitOverride, estimate_weight_grams,
};
use cad3d_export::{ExportFormat, export_bom_csv, export_scene};
use cad3d_render::{
    Cad3dRenderer, ClipAxis, ClipConfig, OrbitCamera, ProjectionMode, RenderStyle, ShadingMode,
    ViewPreset, ViewportRenderParams, render_offscreen_rgba, save_rgba_as_png,
};
use eframe::egui::{self, Color32, CornerRadius, Margin, Pos2, Rect, Sense, Stroke, Vec2};
use eframe::egui_wgpu;

use crate::settings::{AppSettings, MousePreset};
use crate::shell_ext;
use crate::single_instance::SingleInstanceGuard;
use crate::theme::{
    ThemePalette, apply_zen3d_theme, floating_card_frame, kv_row, mini_icon_btn, paint_brand_mark,
    part_check, section_header, segment_tab, subtle_vsep, toolbar_btn, toolbar_toggle,
};
use crate::updater::{UpdateCheckResult, check_latest_release};
use crate::viewcube::draw_viewcube;

const APP_VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));
const APP_LICENSE: &str = "Apache-2.0";
const APP_TAGLINE: &str = "极致轻量、秒开即用的离线 3D CAD 看图与审图器";
const APP_PRIVACY_NOTE: &str = "完全本地离线 · 模型数据不上传";
const GITHUB_REPO_URL: &str = "https://github.com/alaonx/Zen3D";
const GITHUB_ISSUES_URL: &str = "https://github.com/alaonx/Zen3D/issues";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AboutTab {
    About,
    Shortcuts,
}

#[derive(Debug, Clone)]
enum UpdateUiState {
    Idle,
    Checking,
    Done(UpdateCheckResult),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolMode {
    Select,
    Measure,
}

#[derive(Debug, Clone)]
struct ViewportContextMenu {
    screen_pos: Pos2,
    is_secondary: bool,
    hit_node: Option<usize>,
    hit_info: Option<SingleElementInfo>,
    opened_frame: u64,
}

#[derive(Debug, Clone, Copy)]
struct RightPressState {
    is_secondary: bool,
    origin: Pos2,
    max_move_dist: f32,
}

const RIGHT_CLICK_DEADZONE_PT: f32 = 6.0;

/// 单个 3D 视口槽位状态（主视口 = 0，右分屏对比视口 = 1）
struct ViewportSlot {
    slot_id: u64,
    doc: Arc<SceneDocument>,
    doc_version: u64,
    picker: ScenePicker,
    camera: OrbitCamera,
    selected_node: Option<usize>,
    selected_face: Option<(usize, usize)>,
    pick_a: Option<PickHit>,
    single_info: Option<SingleElementInfo>,
    measurements: Vec<(u32, PairMeasurement)>,
    next_measure_id: u32,
    explode_factor: f32,
    clip: ClipConfig,
    show_bounds: bool,
    collapsed_nodes: HashSet<usize>,
    isolated_node: Option<usize>,
    pre_isolate_visibility: Option<Vec<bool>>,
    diff_stats: Option<DiffStats>,
}

impl ViewportSlot {
    fn new(slot_id: u64, doc: SceneDocument) -> Self {
        let mut camera = OrbitCamera::default();
        camera.fit_bounds(&doc.bounds, false);
        let picker = ScenePicker::build(&doc);
        Self {
            slot_id,
            doc: Arc::new(doc),
            doc_version: 1,
            picker,
            camera,
            selected_node: None,
            selected_face: None,
            pick_a: None,
            single_info: None,
            measurements: Vec::new(),
            next_measure_id: 1,
            explode_factor: 0.0,
            clip: ClipConfig::default(),
            show_bounds: false,
            collapsed_nodes: HashSet::new(),
            isolated_node: None,
            pre_isolate_visibility: None,
            diff_stats: None,
        }
    }

    fn set_document(&mut self, doc: SceneDocument) {
        self.camera.fit_bounds(&doc.bounds, false);
        self.picker = ScenePicker::build(&doc);
        self.doc = Arc::new(doc);
        self.doc_version = self.doc_version.wrapping_add(1);
        self.selected_node = None;
        self.selected_face = None;
        self.pick_a = None;
        self.single_info = None;
        self.measurements.clear();
        self.next_measure_id = 1;
        self.explode_factor = 0.0;
        self.collapsed_nodes.clear();
        self.isolated_node = None;
        self.pre_isolate_visibility = None;
        self.diff_stats = None;
    }

    /// 可逆切换孤立状态：再次点击同一节点即恢复孤立前的显隐快照
    fn toggle_isolate(&mut self, target_id: usize) -> bool {
        if self.isolated_node == Some(target_id) {
            self.restore_from_isolate();
            false
        } else {
            if self.pre_isolate_visibility.is_none() {
                self.pre_isolate_visibility =
                    Some(self.doc.nodes.iter().map(|n| n.visible).collect());
            }
            self.mutate_doc(|d| d.isolate_node(target_id));
            self.isolated_node = Some(target_id);
            true
        }
    }

    fn restore_from_isolate(&mut self) {
        if let Some(prev) = self.pre_isolate_visibility.take() {
            self.mutate_doc(|d| {
                if prev.len() == d.nodes.len() {
                    for (node, vis) in d.nodes.iter_mut().zip(prev) {
                        node.visible = vis;
                    }
                } else {
                    d.show_all_nodes();
                }
            });
        } else {
            self.mutate_doc(|d| d.show_all_nodes());
        }
        self.isolated_node = None;
    }

    fn show_all_and_clear_isolate(&mut self) {
        self.isolated_node = None;
        self.pre_isolate_visibility = None;
        self.mutate_doc(|d| d.show_all_nodes());
    }

    fn mutate_doc(&mut self, f: impl FnOnce(&mut SceneDocument)) {
        let doc_mut = Arc::make_mut(&mut self.doc);
        f(doc_mut);
    }

    fn clear_measurements(&mut self) {
        self.pick_a = None;
        self.measurements.clear();
        self.next_measure_id = 1;
        self.single_info = None;
        self.selected_face = None;
    }

    fn build_render_params(
        &self,
        style: RenderStyle,
        shading: ShadingMode,
        dark_theme: bool,
        show_grid: bool,
        transparent_bg: bool,
    ) -> ViewportRenderParams {
        let mut overlay_lines = Vec::new();
        let cross_sz = (self.doc.bounds.diagonal() * 0.015).clamp(0.8, 8.0);
        for (_, m) in &self.measurements {
            let a = [m.p1[0] as f32, m.p1[1] as f32, m.p1[2] as f32];
            let b = [m.p2[0] as f32, m.p2[1] as f32, m.p2[2] as f32];
            overlay_lines.push((a, b, [0.15, 0.54, 1.0, 1.0]));
            for pt in [a, b] {
                overlay_lines.push(([pt[0] - cross_sz, pt[1], pt[2]], [pt[0] + cross_sz, pt[1], pt[2]], [1.0, 0.48, 0.14, 1.0]));
                overlay_lines.push(([pt[0], pt[1] - cross_sz, pt[2]], [pt[0], pt[1] + cross_sz, pt[2]], [1.0, 0.48, 0.14, 1.0]));
                overlay_lines.push(([pt[0], pt[1], pt[2] - cross_sz], [pt[0], pt[1], pt[2] + cross_sz], [1.0, 0.48, 0.14, 1.0]));
            }
        }
        if let Some(ref hit) = self.pick_a {
            let pt = hit.snapped_point.to_array();
            overlay_lines.push(([pt[0] - cross_sz, pt[1], pt[2]], [pt[0] + cross_sz, pt[1], pt[2]], [0.15, 0.72, 1.0, 1.0]));
            overlay_lines.push(([pt[0], pt[1] - cross_sz, pt[2]], [pt[0], pt[1] + cross_sz, pt[2]], [0.15, 0.72, 1.0, 1.0]));
            overlay_lines.push(([pt[0], pt[1], pt[2] - cross_sz], [pt[0], pt[1], pt[2] + cross_sz], [0.15, 0.72, 1.0, 1.0]));
        }

        ViewportRenderParams {
            style,
            shading,
            dark_theme,
            transparent_bg,
            show_grid,
            show_bounds: self.show_bounds,
            explode_factor: self.explode_factor,
            clip: self.clip,
            selected_node: self.selected_node,
            selected_face: self.selected_face,
            overlay_lines,
        }
    }
}

/// 注入到 egui_wgpu PaintCallback 的 3D 视口渲染任务
struct ViewportPaintCallback {
    renderer: Arc<Mutex<Cad3dRenderer>>,
    slot_id: u64,
    doc_version: u64,
    doc: Arc<SceneDocument>,
    camera: OrbitCamera,
    rect_px: [f32; 4],
    params: ViewportRenderParams,
}

impl egui_wgpu::CallbackTrait for ViewportPaintCallback {
    fn prepare(
        &self,
        device: &egui_wgpu::wgpu::Device,
        _queue: &egui_wgpu::wgpu::Queue,
        _screen_descriptor: &egui_wgpu::ScreenDescriptor,
        egui_encoder: &mut egui_wgpu::wgpu::CommandEncoder,
        _callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<egui_wgpu::wgpu::CommandBuffer> {
        let w = (self.rect_px[2].round() as u32).max(16);
        let h = (self.rect_px[3].round() as u32).max(16);
        if let Ok(mut renderer) = self.renderer.lock() {
            renderer.render_slot(
                device,
                egui_encoder,
                self.slot_id,
                self.doc_version,
                &self.doc,
                &self.camera,
                w,
                h,
                &self.params,
            );
        }
        Vec::new()
    }

    fn paint(
        &self,
        info: egui::PaintCallbackInfo,
        render_pass: &mut egui_wgpu::wgpu::RenderPass<'static>,
        _callback_resources: &egui_wgpu::CallbackResources,
    ) {
        let vp = info.viewport_in_pixels();
        let rect_px = [
            vp.left_px as f32,
            vp.top_px as f32,
            vp.width_px as f32,
            vp.height_px as f32,
        ];
        if let Ok(renderer) = self.renderer.lock() {
            renderer.blit_slot_to_pass(render_pass, self.slot_id, rect_px, info.screen_size_px);
        }
    }
}

pub struct Zen3dApp {
    renderer: Arc<Mutex<Cad3dRenderer>>,
    wgpu_device: egui_wgpu::wgpu::Device,
    wgpu_queue: egui_wgpu::wgpu::Queue,

    primary: ViewportSlot,
    secondary: Option<ViewportSlot>,
    split_compare: bool,
    sync_split_cameras: bool,
    active_slot_is_secondary: bool,

    tool: ToolMode,
    style: RenderStyle,
    shading: ShadingMode,
    settings: AppSettings,
    kernel_status: OcctKernelStatus,

    show_left_panel: bool,
    show_clip_card: bool,
    show_explode_card: bool,
    show_weight_card: bool,
    zen_mode: bool,

    show_export_modal: bool,
    export_format: ExportFormat,
    show_diff_modal: bool,
    diff_base_path: Option<PathBuf>,
    diff_target_path: Option<PathBuf>,
    diff_align: DiffAlignMode,
    diff_tol_mm: f32,
    show_about_modal: bool,
    about_tab: AboutTab,
    update_state: UpdateUiState,
    update_rx: Option<Receiver<UpdateCheckResult>>,
    brand_icon_tex: Option<egui::TextureHandle>,

    context_menu: Option<ViewportContextMenu>,
    right_press: Option<RightPressState>,

    tree_filter: String,
    custom_density_text: String,
    use_custom_density: bool,

    toast: Option<(String, Instant)>,
    last_frame_time: Instant,
    instance_guard: SingleInstanceGuard,
}

impl Zen3dApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        initial_paths: Vec<PathBuf>,
        mut settings: AppSettings,
        instance_guard: SingleInstanceGuard,
        launch_opts: crate::LaunchOptions,
    ) -> Self {
        let render_state = cc
            .wgpu_render_state
            .as_ref()
            .expect("Zen3D 需要 wgpu 渲染后端支持");
        let wgpu_device = render_state.device.clone();
        let wgpu_queue = render_state.queue.clone();
        let renderer = Arc::new(Mutex::new(Cad3dRenderer::new(
            &wgpu_device,
            render_state.target_format,
        )));

        let kernel_status = occt_kernel_status();

        let (initial_doc, init_toast) = if !initial_paths.is_empty() {
            match cad3d_core::load_paths(&initial_paths) {
                Ok(doc) => {
                    if let Some(p) = initial_paths.first().filter(|p| p.is_file()) {
                        settings.push_recent(p.clone());
                    }
                    let msg = format!(
                        "已加载 {}（{} 个零件，{} 面）",
                        doc.title,
                        doc.parts.len(),
                        doc.total_triangles()
                    );
                    (doc, Some(msg))
                }
                Err(e) => (
                    cad3d_core::create_demo_assembly(),
                    Some(format!("打开失败: {e}")),
                ),
            }
        } else {
            (cad3d_core::create_demo_assembly(), None)
        };

        let custom_density_text = format!("{:.2}", settings.custom_density);
        let brand_icon_tex = crate::decode_app_icon_rgba().map(|(w, h, rgba)| {
            let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            cc.egui_ctx
                .load_texture("zen3d_brand_icon", img, egui::TextureOptions::LINEAR)
        });
        let mut app = Self {
            renderer,
            wgpu_device,
            wgpu_queue,
            primary: ViewportSlot::new(0, initial_doc),
            secondary: None,
            split_compare: false,
            sync_split_cameras: true,
            active_slot_is_secondary: false,
            tool: ToolMode::Select,
            style: RenderStyle::ShadedWithEdges,
            shading: ShadingMode::MetallicPbr,
            settings,
            kernel_status,
            show_left_panel: true,
            show_clip_card: false,
            show_explode_card: false,
            show_weight_card: true,
            zen_mode: false,
            show_export_modal: false,
            export_format: ExportFormat::StlBinary,
            show_diff_modal: false,
            diff_base_path: None,
            diff_target_path: None,
            diff_align: DiffAlignMode::WorldOrigin,
            diff_tol_mm: 0.20,
            show_about_modal: launch_opts.show_about,
            about_tab: AboutTab::About,
            update_state: UpdateUiState::Idle,
            update_rx: None,
            brand_icon_tex,
            context_menu: None,
            right_press: None,
            tree_filter: String::new(),
            custom_density_text,
            use_custom_density: false,
            toast: init_toast.map(|m| (m, Instant::now())),
            last_frame_time: Instant::now(),
            instance_guard,
        };
        if let Some(w) = app.primary.doc.warnings.first().cloned() {
            app.set_toast(w);
        }
        if let Some(exp) = launch_opts.explode {
            app.primary.explode_factor = exp.clamp(0.0, 1.0);
            app.show_explode_card = true;
        }
        if let Some(clip_r) = launch_opts.clip_y {
            app.primary.clip.enabled = true;
            app.primary.clip.axis = ClipAxis::Y;
            app.primary.clip.ratio = clip_r.clamp(0.05, 0.95);
            app.primary.clip.invert = true;
            app.show_clip_card = true;
        }
        if launch_opts.split {
            app.toggle_split_compare();
        }
        if launch_opts.clay {
            app.shading = ShadingMode::ClayModel;
        }
        if launch_opts.demo_diff {
            app.run_demo_3d_diff();
        }
        app
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    fn start_update_check(&mut self, ctx: &egui::Context) {
        if matches!(self.update_state, UpdateUiState::Checking) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.update_state = UpdateUiState::Checking;
        self.update_rx = Some(rx);
        let ctx_clone = ctx.clone();
        std::thread::spawn(move || {
            let res = check_latest_release(env!("CARGO_PKG_VERSION"));
            let _ = tx.send(res);
            ctx_clone.request_repaint();
        });
    }

    fn poll_update_check(&mut self) {
        let Some(ref rx) = self.update_rx else {
            return;
        };
        if let Ok(res) = rx.try_recv() {
            self.update_state = UpdateUiState::Done(res);
            self.update_rx = None;
        }
    }

    fn paint_brand_icon(&self, ui: &mut egui::Ui, p: &ThemePalette, size: f32) {
        if let Some(ref tex) = self.brand_icon_tex {
            ui.add(egui::Image::new((tex.id(), Vec2::splat(size))));
        } else {
            paint_brand_mark(ui, p, size);
        }
    }

    fn active_slot(&self) -> &ViewportSlot {
        if self.split_compare && self.active_slot_is_secondary {
            self.secondary.as_ref().unwrap_or(&self.primary)
        } else {
            &self.primary
        }
    }

    fn active_slot_mut(&mut self) -> &mut ViewportSlot {
        if self.split_compare && self.active_slot_is_secondary {
            if self.secondary.is_some() {
                return self.secondary.as_mut().unwrap();
            }
        }
        &mut self.primary
    }

    fn load_paths_into_active(&mut self, paths: &[PathBuf], append: bool) {
        if paths.is_empty() {
            return;
        }
        match cad3d_core::load_paths(paths) {
            Ok(doc) => {
                let first_warn = doc.warnings.first().cloned();
                let title = doc.title.clone();
                let tris = doc.total_triangles();
                let backend = doc.backend.label();
                if let Some(p) = paths.first().filter(|p| p.is_file()) {
                    self.settings.push_recent(p.clone());
                }
                let slot = self.active_slot_mut();
                if append && !slot.doc.is_empty() {
                    let mut merged = (*slot.doc).clone();
                    merged.append_arranged(doc);
                    slot.set_document(merged);
                } else {
                    slot.set_document(doc);
                }
                if let Some(w) = first_warn {
                    self.set_toast(w);
                } else {
                    self.set_toast(format!("已打开 {title}（{tris} 三角形 · {backend}）"));
                }
            }
            Err(e) => self.set_toast(format!("加载失败: {e}")),
        }
    }

    fn open_file_dialog(&mut self, append: bool) {
        let dialog = rfd::FileDialog::new().add_filter(
            "3D CAD 模型",
            &[
                "step", "stp", "iges", "igs", "brep", "stl", "obj", "3mf", "ply", "glb", "gltf",
            ],
        );
        if let Some(files) = dialog.pick_files() {
            self.load_paths_into_active(&files, append);
        }
    }

    fn copy_screenshot_to_clipboard(&mut self, transparent: bool) {
        let slot = self.active_slot();
        let params = slot.build_render_params(
            self.style,
            self.shading,
            self.settings.dark_theme,
            self.settings.show_grid && !transparent,
            transparent,
        );
        match render_offscreen_rgba(
            &self.wgpu_device,
            &self.wgpu_queue,
            &slot.doc,
            &slot.camera,
            1920,
            1080,
            &params,
        ) {
            Ok(img) => match arboard::Clipboard::new() {
                Ok(mut cb) => {
                    let data = arboard::ImageData {
                        width: img.width as usize,
                        height: img.height as usize,
                        bytes: std::borrow::Cow::Owned(img.rgba),
                    };
                    if let Err(e) = cb.set_image(data) {
                        self.set_toast(format!("写入剪贴板失败: {e}"));
                    } else {
                        self.set_toast(if transparent {
                            "已复制 1080P 透明底高清图到剪贴板，可直接 Ctrl+V 粘贴"
                        } else {
                            "已复制 1080P 高清截图到剪贴板，可直接 Ctrl+V 粘贴"
                        });
                    }
                }
                Err(e) => self.set_toast(format!("无法访问剪贴板: {e}")),
            },
            Err(e) => self.set_toast(format!("截图渲染失败: {e}")),
        }
    }

    fn export_png_dialog(&mut self, transparent: bool) {
        let default_name = format!(
            "{}_4k.png",
            self.active_slot()
                .doc
                .title
                .split('.')
                .next()
                .unwrap_or("zen3d")
        );
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name(&default_name)
            .add_filter("PNG 高清图", &["png"])
            .save_file()
        {
            let slot = self.active_slot();
            let params = slot.build_render_params(
                self.style,
                self.shading,
                self.settings.dark_theme,
                self.settings.show_grid && !transparent,
                transparent,
            );
            match render_offscreen_rgba(
                &self.wgpu_device,
                &self.wgpu_queue,
                &slot.doc,
                &slot.camera,
                2560,
                1440,
                &params,
            )
            .and_then(|img| save_rgba_as_png(&img, &path))
            {
                Ok(()) => self.set_toast(format!("已导出高清 PNG: {}", path.display())),
                Err(e) => self.set_toast(format!("导出 PNG 失败: {e}")),
            }
        }
    }

    fn current_density(&self) -> f64 {
        if self.use_custom_density {
            self.settings.custom_density.clamp(0.05, 30.0)
        } else {
            MATERIAL_PRESETS
                .get(self.settings.material_index)
                .map(|m| m.density_g_cm3)
                .unwrap_or(7.85)
        }
    }

    fn current_material_name(&self) -> String {
        if self.use_custom_density {
            format!("自定义 ({:.2})", self.settings.custom_density)
        } else {
            MATERIAL_PRESETS
                .get(self.settings.material_index)
                .map(|m| m.name.to_string())
                .unwrap_or_else(|| "碳钢 Q235".to_string())
        }
    }

    fn export_bom_dialog(&mut self) {
        let stem = self
            .active_slot()
            .doc
            .title
            .split('.')
            .next()
            .unwrap_or("zen3d");
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name(format!("{stem}_BOM.csv"))
            .add_filter("BOM 汇总表 (CSV / Excel 直开)", &["csv"])
            .save_file()
        {
            let mat = self.current_material_name();
            let density = self.current_density();
            let slot = self.active_slot();
            match export_bom_csv(&slot.doc, &path, &mat, density) {
                Ok(n) => self.set_toast(format!("已导出 {n} 项零件 BOM 重量表: {}", path.display())),
                Err(e) => self.set_toast(format!("BOM 导出失败: {e}")),
            }
        }
    }

    fn apply_3d_diff_result(&mut self, base: &SceneDocument, target: &SceneDocument) {
        let (diff_doc, stats) = compute_3d_diff(base, target, self.diff_align, self.diff_tol_mm);
        let msg = format!(
            "3D 差异比对完成：未变 {} 面 / 新增 {} 面 / 删除 {} 面（最大偏差 {:.2} mm）",
            stats.unchanged_tris, stats.added_tris, stats.removed_tris, stats.max_deviation_mm
        );
        self.split_compare = false;
        self.active_slot_is_secondary = false;
        self.primary.set_document(diff_doc);
        self.primary.diff_stats = Some(stats);
        self.set_toast(msg);
    }

    fn run_demo_3d_diff(&mut self) {
        let old_doc = cad3d_core::create_demo_assembly();
        let mut new_doc = cad3d_core::create_demo_assembly();
        // 模拟机械改版：端面压盖上移 8mm、4 颗螺栓同步微调位置
        if let Some(cap) = new_doc.nodes.get_mut(4) {
            cap.local_transform = glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.0, 72.0));
        }
        if let Some(bolt) = new_doc.nodes.get_mut(6) {
            bolt.local_transform = glam::Mat4::from_translation(glam::Vec3::new(-40.0, -26.0, 0.0));
        }
        new_doc.rebuild_transforms_and_bounds();
        self.apply_3d_diff_result(&old_doc, &new_doc);
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let mut trigger_screenshot = false;
        let mut trigger_transparent_shot = false;
        let mut toggle_split = false;

        ctx.input(|i| {
            if i.key_pressed(egui::Key::Tab) || i.key_pressed(egui::Key::F11) {
                self.zen_mode = !self.zen_mode;
            }
            if i.key_pressed(egui::Key::Escape) {
                if self.context_menu.is_some() {
                    self.context_menu = None;
                } else if self.show_export_modal
                    || self.show_diff_modal
                    || self.show_about_modal
                {
                    self.show_export_modal = false;
                    self.show_diff_modal = false;
                    self.show_about_modal = false;
                } else if self.active_slot().pick_a.is_some()
                    || !self.active_slot().measurements.is_empty()
                    || self.active_slot().selected_face.is_some()
                {
                    self.active_slot_mut().clear_measurements();
                } else if self.zen_mode {
                    self.zen_mode = false;
                }
            }
            if i.key_pressed(egui::Key::V) {
                self.tool = ToolMode::Select;
            }
            if i.key_pressed(egui::Key::D) {
                self.tool = ToolMode::Measure;
            }
            if i.key_pressed(egui::Key::L) {
                self.show_left_panel = !self.show_left_panel;
            }
            if i.key_pressed(egui::Key::F) {
                let b = self.active_slot().doc.bounds;
                self.active_slot_mut().camera.fit_bounds(&b, true);
            }
            if i.key_pressed(egui::Key::P) {
                let cam = &mut self.active_slot_mut().camera;
                cam.projection = match cam.projection {
                    ProjectionMode::Perspective => ProjectionMode::Orthographic,
                    ProjectionMode::Orthographic => ProjectionMode::Perspective,
                };
            }
            if i.key_pressed(egui::Key::Num1) {
                let b = self.active_slot().doc.bounds;
                self.active_slot_mut().camera.animate_to_preset(ViewPreset::Front, Some(&b));
            }
            if i.key_pressed(egui::Key::Num2) {
                let b = self.active_slot().doc.bounds;
                self.active_slot_mut().camera.animate_to_preset(ViewPreset::Back, Some(&b));
            }
            if i.key_pressed(egui::Key::Num3) {
                let b = self.active_slot().doc.bounds;
                self.active_slot_mut().camera.animate_to_preset(ViewPreset::Right, Some(&b));
            }
            if i.key_pressed(egui::Key::Num4) {
                let b = self.active_slot().doc.bounds;
                self.active_slot_mut().camera.animate_to_preset(ViewPreset::Left, Some(&b));
            }
            if i.key_pressed(egui::Key::Num5) {
                let b = self.active_slot().doc.bounds;
                self.active_slot_mut().camera.animate_to_preset(ViewPreset::Top, Some(&b));
            }
            if i.key_pressed(egui::Key::Num6) {
                let b = self.active_slot().doc.bounds;
                self.active_slot_mut().camera.animate_to_preset(ViewPreset::Bottom, Some(&b));
            }
            if i.key_pressed(egui::Key::Num7) {
                let b = self.active_slot().doc.bounds;
                self.active_slot_mut().camera.animate_to_preset(ViewPreset::Iso, Some(&b));
            }
            if i.modifiers.command && i.modifiers.shift && i.key_pressed(egui::Key::C) {
                trigger_transparent_shot = true;
            } else if i.modifiers.command && i.key_pressed(egui::Key::C) {
                trigger_screenshot = true;
            }
            if i.modifiers.command && i.key_pressed(egui::Key::B) {
                toggle_split = true;
            }
        });

        if trigger_transparent_shot {
            self.copy_screenshot_to_clipboard(true);
        } else if trigger_screenshot {
            self.copy_screenshot_to_clipboard(self.settings.transparent_screenshot);
        }
        if toggle_split {
            self.toggle_split_compare();
        }
    }

    fn toggle_split_compare(&mut self) {
        self.split_compare = !self.split_compare;
        if self.split_compare && self.secondary.is_none() {
            let mut right = ViewportSlot::new(1, (*self.primary.doc).clone());
            right.camera = self.primary.camera.clone();
            self.secondary = Some(right);
        }
    }

    fn draw_top_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, p: &ThemePalette) {
        egui::Panel::top("zen3d_top_bar")
            .exact_size(42.0)
            .frame(
                egui::Frame::new()
                    .fill(p.surface_bar)
                    .stroke(Stroke::new(1.0, p.border))
                    .inner_margin(Margin::symmetric(10, 0)),
            )
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;

                    paint_brand_mark(ui, p, 22.0);
                    ui.label(
                        egui::RichText::new("Zen3D")
                            .size(14.5)
                            .strong()
                            .color(p.text_primary),
                    );
                    subtle_vsep(ui, p);

                    if toolbar_btn(ui, p, "打开", true).clicked() {
                        self.open_file_dialog(false);
                    }
                    if toolbar_btn(ui, p, "追加", true)
                        .on_hover_text("追加多个 3D 模型并自动留间距整齐摆阵同屏检视")
                        .clicked()
                    {
                        self.open_file_dialog(true);
                    }
                    if toolbar_btn(ui, p, "导出", !self.active_slot().doc.is_empty()).clicked() {
                        self.show_export_modal = true;
                    }

                    // 极简下拉「工作台」菜单（无易缺字字符）
                    ui.menu_button(
                        egui::RichText::new("工作台")
                            .size(12.5)
                            .color(p.text_primary),
                        |ui| {
                            ui.set_min_width(210.0);
                            if ui.button("加载内置机械演示装配体").clicked() {
                                self.active_slot_mut()
                                    .set_document(cad3d_core::create_demo_assembly());
                                self.set_toast("已加载内置精密轴承座演示装配体");
                                ui.close();
                            }
                            if ui.button("3D 叠合找不同 (Diff Overlay)...").clicked() {
                                self.show_diff_modal = true;
                                ui.close();
                            }
                            if ui.button("导出装配体 BOM 重量表 (CSV)...").clicked() {
                                self.export_bom_dialog();
                                ui.close();
                            }
                            ui.separator();
                            ui.label(
                                egui::RichText::new("外观材质质感")
                                    .size(11.0)
                                    .color(p.text_secondary),
                            );
                            for sh in [
                                ShadingMode::MetallicPbr,
                                ShadingMode::EngineeringMatte,
                                ShadingMode::ClayModel,
                            ] {
                                if ui.selectable_label(self.shading == sh, sh.label()).clicked() {
                                    self.shading = sh;
                                    ui.close();
                                }
                            }
                            ui.separator();
                            ui.label(
                                egui::RichText::new("鼠标操控习惯")
                                    .size(11.0)
                                    .color(p.text_secondary),
                            );
                            for preset in [MousePreset::Standard, MousePreset::SolidWorks] {
                                if ui
                                    .selectable_label(
                                        self.settings.mouse_preset == preset,
                                        preset.label(),
                                    )
                                    .clicked()
                                {
                                    self.settings.mouse_preset = preset;
                                    self.settings.save();
                                    ui.close();
                                }
                            }
                            ui.separator();
                            if ui.checkbox(&mut self.settings.show_grid, "显示地面工程网格").changed() {
                                self.settings.save();
                            }
                            if ui
                                .checkbox(
                                    &mut self.settings.transparent_screenshot,
                                    "Ctrl+C 默认使用透明背景",
                                )
                                .changed()
                            {
                                self.settings.save();
                            }
                            if !self.settings.recent_files.is_empty() {
                                ui.separator();
                                ui.label(
                                    egui::RichText::new("最近打开")
                                        .size(11.0)
                                        .color(p.text_secondary),
                                );
                                let recents = self.settings.recent_files.clone();
                                for path in recents.into_iter().take(6) {
                                    let name = path
                                        .file_name()
                                        .map(|s| s.to_string_lossy().to_string())
                                        .unwrap_or_else(|| path.display().to_string());
                                    if ui.button(name).clicked() {
                                        self.load_paths_into_active(&[path], false);
                                        ui.close();
                                    }
                                }
                            }
                            ui.separator();
                            #[cfg(target_os = "windows")]
                            {
                                if ui.button("注册 Windows 右键菜单与打开方式").clicked() {
                                    match shell_ext::register_context_menu() {
                                        Ok(m) | Err(m) => self.set_toast(m),
                                    }
                                    ui.close();
                                }
                                if ui.button("移除 Windows 右键菜单").clicked() {
                                    match shell_ext::unregister_context_menu() {
                                        Ok(m) | Err(m) => self.set_toast(m),
                                    }
                                    ui.close();
                                }
                                ui.separator();
                            }
                            if ui.button("快捷键速览").clicked() {
                                self.about_tab = AboutTab::Shortcuts;
                                self.show_about_modal = true;
                                ui.close();
                            }
                            if ui.button("关于 Zen3D 与内核状态").clicked() {
                                self.about_tab = AboutTab::About;
                                self.show_about_modal = true;
                                ui.close();
                            }
                        },
                    );

                    subtle_vsep(ui, p);

                    // 模式分段胶囊：选择 / 测量
                    egui::Frame::new()
                        .fill(p.surface_subtle)
                        .corner_radius(CornerRadius::same(7))
                        .inner_margin(Margin::same(2))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                if segment_tab(ui, p, self.tool == ToolMode::Select, "选择 V").clicked() {
                                    self.tool = ToolMode::Select;
                                }
                                if segment_tab(ui, p, self.tool == ToolMode::Measure, "测量 D").clicked() {
                                    self.tool = ToolMode::Measure;
                                }
                            });
                        });

                    // 显示模式分段胶囊
                    egui::Frame::new()
                        .fill(p.surface_subtle)
                        .corner_radius(CornerRadius::same(7))
                        .inner_margin(Margin::same(2))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                for st in [
                                    RenderStyle::ShadedWithEdges,
                                    RenderStyle::Shaded,
                                    RenderStyle::Wireframe,
                                    RenderStyle::XRay,
                                ] {
                                    if segment_tab(ui, p, self.style == st, st.label()).clicked() {
                                        self.style = st;
                                    }
                                }
                            });
                        });

                    subtle_vsep(ui, p);

                    let is_clipping = self.show_clip_card || self.active_slot().clip.enabled;
                    if toolbar_toggle(ui, p, is_clipping, "剖切").clicked() {
                        if is_clipping {
                            self.show_clip_card = false;
                            self.active_slot_mut().clip.enabled = false;
                        } else {
                            self.show_clip_card = true;
                            self.active_slot_mut().clip.enabled = true;
                        }
                    }
                    let is_exploded =
                        self.show_explode_card || self.active_slot().explode_factor > 0.01;
                    if toolbar_toggle(ui, p, is_exploded, "爆炸")
                        .on_hover_text("点击 100% 一键爆炸，再次点击恢复装配原位")
                        .clicked()
                    {
                        if is_exploded {
                            self.active_slot_mut().explode_factor = 0.0;
                            self.show_explode_card = false;
                        } else {
                            self.active_slot_mut().explode_factor = 1.0;
                            self.show_explode_card = true;
                        }
                    }
                    if toolbar_toggle(ui, p, self.show_weight_card, "重量").clicked() {
                        self.show_weight_card = !self.show_weight_card;
                    }
                    if toolbar_toggle(ui, p, self.split_compare, "分屏").clicked() {
                        self.toggle_split_compare();
                    }

                    // 右侧紧凑功能按钮
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let theme_lbl = if self.settings.dark_theme { "浅色" } else { "深色" };
                        if toolbar_btn(ui, p, theme_lbl, true).clicked() {
                            self.settings.dark_theme = !self.settings.dark_theme;
                            apply_zen3d_theme(ctx, self.settings.dark_theme);
                            self.settings.save();
                        }
                        if toolbar_btn(ui, p, "截图", true)
                            .on_hover_text("一键渲染 1080P 纯透明背景高清图到剪贴板 (Ctrl+Shift+C)")
                            .clicked()
                        {
                            self.copy_screenshot_to_clipboard(true);
                        }
                        let is_ortho = self.active_slot().camera.projection == ProjectionMode::Orthographic;
                        if toolbar_toggle(ui, p, is_ortho, if is_ortho { "正交" } else { "透视" })
                            .on_hover_text("切换透视 / 工程正交投影 (P)")
                            .clicked()
                        {
                            let cam = &mut self.active_slot_mut().camera;
                            cam.projection = if is_ortho {
                                ProjectionMode::Perspective
                            } else {
                                ProjectionMode::Orthographic
                            };
                        }
                        if toolbar_btn(ui, p, "居中 F", true).clicked() {
                            let b = self.active_slot().doc.bounds;
                            self.active_slot_mut().camera.fit_bounds(&b, true);
                        }
                    });
                });
            });
    }

    fn draw_left_assembly_panel(&mut self, ui: &mut egui::Ui, p: &ThemePalette) {
        if !self.show_left_panel || self.zen_mode {
            return;
        }
        egui::Panel::left("zen3d_assembly_panel")
            .default_size(256.0)
            .size_range(210.0..=360.0)
            .frame(
                egui::Frame::new()
                    .fill(p.surface_panel)
                    .stroke(Stroke::new(1.0, p.border))
                    .inner_margin(Margin::same(10)),
            )
            .show(ui, |ui| {
                let part_count = self.active_slot().doc.parts.len();
                let badge = format!("{part_count} 件");
                ui.horizontal(|ui| {
                    section_header(ui, p, "装配结构树", Some(&badge));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("全显").size(11.0).color(p.accent_text),
                                )
                                .fill(p.accent_soft)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(5)),
                            )
                            .clicked()
                        {
                            self.active_slot_mut().show_all_and_clear_isolate();
                        }
                    });
                });

                ui.add_space(4.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.tree_filter)
                        .hint_text("搜索零件名称...")
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(6.0);

                // 树内容区
                let filter_lower = self.tree_filter.trim().to_ascii_lowercase();
                let mut actions: Vec<TreeAction> = Vec::new();
                let avail_h = (ui.available_height() - 108.0).max(120.0);

                egui::ScrollArea::vertical()
                    .max_height(avail_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let slot = self.active_slot();
                        let roots = slot.doc.roots.clone();
                        for r in roots {
                            render_tree_node(
                                ui,
                                p,
                                &slot.doc,
                                r,
                                0,
                                &filter_lower,
                                slot.selected_node,
                                &slot.collapsed_nodes,
                                &mut actions,
                            );
                        }
                    });

                for act in actions {
                    match act {
                        TreeAction::Select(id) => {
                            let slot = self.active_slot_mut();
                            slot.selected_node = if slot.selected_node == Some(id) { None } else { Some(id) };
                            slot.selected_face = None;
                        }
                        TreeAction::Isolate(id) => {
                            let isolated = self.active_slot_mut().toggle_isolate(id);
                            self.active_slot_mut().selected_node = Some(id);
                            if isolated {
                                self.set_toast("已孤立显示选中零件（再次双击或点「取消孤立」恢复）");
                            } else {
                                self.set_toast("已取消孤立并恢复原显隐状态");
                            }
                        }
                        TreeAction::ToggleVisible(id) => {
                            self.active_slot_mut().mutate_doc(|d| {
                                if let Some(n) = d.nodes.get_mut(id) {
                                    n.visible = !n.visible;
                                }
                            });
                        }
                        TreeAction::ToggleCollapse(id) => {
                            let slot = self.active_slot_mut();
                            if !slot.collapsed_nodes.remove(&id) {
                                slot.collapsed_nodes.insert(id);
                            }
                        }
                    }
                }

                // 底部选中零件快捷操作区（透明度 + 孤立 + 聚焦）
                ui.separator();
                if let Some(sel_id) = self.active_slot().selected_node {
                    if let Some(node) = self.active_slot().doc.nodes.get(sel_id).cloned() {
                        ui.label(
                            egui::RichText::new(format!("已选: {}", node.name))
                                .size(11.5)
                                .strong()
                                .color(p.text_primary),
                        );
                        let mut opacity = node.opacity;
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("透明度").size(11.0).color(p.text_secondary));
                            if ui
                                .add(egui::Slider::new(&mut opacity, 0.15..=1.0).show_value(false))
                                .changed()
                            {
                                self.active_slot_mut().mutate_doc(|d| {
                                    set_subtree_opacity(d, sel_id, opacity);
                                });
                            }
                            ui.label(
                                egui::RichText::new(format!("{:.0}%", opacity * 100.0))
                                    .size(11.0)
                                    .color(p.text_secondary),
                            );
                        });
                        let is_isolated_here = self.active_slot().isolated_node == Some(sel_id);
                        ui.horizontal(|ui| {
                            let iso_lbl = if is_isolated_here { "取消孤立" } else { "孤立此件" };
                            if toolbar_toggle(ui, p, is_isolated_here, iso_lbl)
                                .on_hover_text("点击孤立当前零件，再次点击恢复孤立前显隐状态")
                                .clicked()
                            {
                                let now_iso = self.active_slot_mut().toggle_isolate(sel_id);
                                self.set_toast(if now_iso {
                                    "已孤立显示选中零件"
                                } else {
                                    "已取消孤立并恢复原显隐状态"
                                });
                            }
                            if ui.button("聚焦缩放").clicked() {
                                let slot = self.active_slot_mut();
                                let mass = slot.doc.visible_mass_summary(Some(sel_id));
                                if mass.bounds.is_valid() {
                                    slot.camera.fit_bounds(&mass.bounds, true);
                                }
                            }
                        });
                    }
                } else if self.active_slot().isolated_node.is_some() {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("当前处于孤立查看").size(11.5).color(p.accent_text));
                        if toolbar_toggle(ui, p, true, "取消孤立").clicked() {
                            self.active_slot_mut().restore_from_isolate();
                            self.set_toast("已取消孤立并恢复原显隐状态");
                        }
                    });
                } else {
                    ui.label(
                        egui::RichText::new("单击零件高亮 · 双击孤立/反孤立\n支持直接拖入多个 3D 模型")
                            .size(11.0)
                            .color(p.text_muted),
                    );
                }
            });
    }

    fn draw_bottom_status_bar(&mut self, ui: &mut egui::Ui, p: &ThemePalette) {
        if self.zen_mode {
            return;
        }
        egui::Panel::bottom("zen3d_status_bar")
            .exact_size(26.0)
            .frame(
                egui::Frame::new()
                    .fill(p.surface_bar)
                    .stroke(Stroke::new(1.0, p.border))
                    .inner_margin(Margin::symmetric(10, 0)),
            )
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    let slot = self.active_slot();
                    ui.label(
                        egui::RichText::new(truncate_str(&slot.doc.title, 26))
                            .size(11.5)
                            .strong()
                            .color(p.text_primary),
                    )
                    .on_hover_text(&slot.doc.title);
                    ui.label(
                        egui::RichText::new(format!(
                            "· {} 零件 · {} 面",
                            slot.doc.parts.len(),
                            slot.doc.total_triangles(),
                        ))
                        .size(11.0)
                        .color(p.text_secondary),
                    );

                    // 内核状态微徽章
                    let (k_text, k_col) = if self.kernel_status.available {
                        ("OCCT 工业核已激活", p.success)
                    } else {
                        ("纯 Rust 极速模式", p.accent)
                    };
                    egui::Frame::new()
                        .fill(k_col.gamma_multiply(0.16))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(6, 1))
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new(k_text).size(10.5).color(k_col));
                        });

                    // Toast 轻提示（严格单行截断防挤压右侧胶囊）
                    if let Some((ref msg, ts)) = self.toast {
                        if ts.elapsed() < Duration::from_secs(6) {
                            subtle_vsep(ui, p);
                            ui.label(
                                egui::RichText::new(truncate_str(msg, 38))
                                    .size(11.0)
                                    .color(p.accent_text),
                            )
                            .on_hover_text(msg);
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;

                        // 一键循环切换外观质感（金属 PBR / 工程哑光 / 工程白模）
                        let sh_btn = egui::Button::new(
                            egui::RichText::new(self.shading.label())
                                .size(10.5)
                                .color(p.text_secondary),
                        )
                        .fill(p.surface_subtle)
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(5));
                        if ui
                            .add(sh_btn)
                            .on_hover_text("切换外观材质质感：金属 PBR / 工程哑光 / 工程白模 Clay")
                            .clicked()
                        {
                            self.shading = match self.shading {
                                ShadingMode::MetallicPbr => ShadingMode::EngineeringMatte,
                                ShadingMode::EngineeringMatte => ShadingMode::ClayModel,
                                ShadingMode::ClayModel => ShadingMode::MetallicPbr,
                            };
                        }

                        // 源单位手动覆写（解决无单位头欧美英寸 STL 尺寸/重量偏差）
                        let cur_unit = self.active_slot().doc.correction.unit;
                        let unit_changed = ui
                            .menu_button(
                                egui::RichText::new(format!("单位: {}", cur_unit.short_label()))
                                    .size(10.5)
                                    .color(if cur_unit != UnitOverride::Millimeter {
                                        p.accent_text
                                    } else {
                                        p.text_secondary
                                    }),
                                |ui| {
                                    let mut chosen = None;
                                    for u in [
                                        UnitOverride::Millimeter,
                                        UnitOverride::Centimeter,
                                        UnitOverride::Meter,
                                        UnitOverride::Inch,
                                    ] {
                                        if ui.selectable_label(cur_unit == u, u.label()).clicked() {
                                            chosen = Some(u);
                                            ui.close();
                                        }
                                    }
                                    chosen
                                },
                            )
                            .inner
                            .flatten();
                        if let Some(new_u) = unit_changed {
                            let slot = self.active_slot_mut();
                            slot.mutate_doc(|d| {
                                d.correction.unit = new_u;
                                d.rebuild_transforms_and_bounds();
                            });
                            let b = slot.doc.bounds;
                            slot.camera.fit_bounds(&b, true);
                            self.set_toast(format!("已将当前模型单位换算为 {}", new_u.label()));
                        }

                        // 一键切换 Y-Up → Z-Up 立起（专治 SolidWorks 躺倒导出的模型）
                        let flipped = self.active_slot().doc.correction.flip_y_to_z;
                        let up_lbl = if flipped { "Y→Z 立起" } else { "Z-Up" };
                        let up_btn = egui::Button::new(
                            egui::RichText::new(up_lbl)
                                .size(10.5)
                                .color(if flipped { p.accent_text } else { p.text_secondary }),
                        )
                        .fill(if flipped { p.accent_soft } else { p.surface_subtle })
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(5));
                        if ui
                            .add(up_btn)
                            .on_hover_text("一键将躺倒的 Y-Up 模型绕 X 轴立起至 Z-Up（再次点击复原）")
                            .clicked()
                        {
                            let slot = self.active_slot_mut();
                            slot.mutate_doc(|d| {
                                d.correction.flip_y_to_z = !d.correction.flip_y_to_z;
                                d.rebuild_transforms_and_bounds();
                            });
                            let b = slot.doc.bounds;
                            slot.camera.fit_bounds(&b, true);
                        }
                    });
                });
            });
    }

    /// 渲染单个 3D 视口（含交互操控、射线拾取、3D 测量线屏幕标签、ViewCube）
    fn draw_3d_viewport(
        &mut self,
        ui: &mut egui::Ui,
        p: &ThemePalette,
        rect: Rect,
        is_secondary: bool,
    ) {
        let id = ui.id().with(if is_secondary { "vp_right" } else { "vp_left" });
        let resp = ui.interact(rect, id, Sense::click_and_drag());
        let pointer_over = resp.hovered();

        // 若点击此视口，切换焦点槽位
        if resp.clicked() || resp.drag_started() {
            self.active_slot_is_secondary = is_secondary;
        }

        // 鼠标操控（兼容标准 3D 与 SolidWorks 习惯）+ 右键短按/拖拽精准分离
        let (scroll, drag_delta, btn_l, btn_r, btn_m, sec_pressed, sec_released, pointer_pos, mods) =
            ui.input(|i| {
                (
                    if pointer_over { i.smooth_scroll_delta.y } else { 0.0 },
                    i.pointer.delta(),
                    i.pointer.primary_down(),
                    i.pointer.secondary_down(),
                    i.pointer.middle_down(),
                    i.pointer.secondary_pressed(),
                    i.pointer.secondary_released(),
                    i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()),
                    i.modifiers,
                )
            });

        // 记录右键在 3D 视口内按下的起点（防微抖丢失右键短按，并防止轻微抖动误转相机）
        if pointer_over && sec_pressed {
            if let Some(pos) = pointer_pos {
                self.active_slot_is_secondary = is_secondary;
                self.right_press = Some(RightPressState {
                    is_secondary,
                    origin: pos,
                    max_move_dist: 0.0,
                });
            }
        }

        let mut suppress_right_drag = false;
        if let Some(ref mut rp) = self.right_press {
            if rp.is_secondary == is_secondary && btn_r {
                if let Some(pos) = pointer_pos {
                    let dist = pos.distance(rp.origin);
                    if dist > rp.max_move_dist {
                        rp.max_move_dist = dist;
                    }
                }
                if rp.max_move_dist <= RIGHT_CLICK_DEADZONE_PT {
                    suppress_right_drag = true;
                }
            }
        }

        let mut cam_changed = false;
        if pointer_over || resp.dragged() {
            let slot = if is_secondary {
                self.secondary.as_mut().unwrap()
            } else {
                &mut self.primary
            };

            if scroll.abs() > 0.01 {
                self.context_menu = None;
                slot.camera.zoom(scroll);
                cam_changed = true;
            }
            if resp.dragged() && drag_delta.length_sq() > 0.0 {
                let right_only = btn_r && !btn_l && !btn_m;
                if !(right_only && suppress_right_drag) {
                    let d = glam::Vec2::new(drag_delta.x, drag_delta.y);
                    match self.settings.mouse_preset {
                        MousePreset::Standard => {
                            if btn_m || (btn_l && mods.shift) || (btn_r && mods.shift) {
                                slot.camera.pan(d, rect.height());
                                cam_changed = true;
                            } else if btn_r || (btn_l && self.tool == ToolMode::Select) {
                                slot.camera.orbit(d);
                                cam_changed = true;
                            }
                        }
                        MousePreset::SolidWorks => {
                            if btn_m && mods.ctrl {
                                slot.camera.pan(d, rect.height());
                                cam_changed = true;
                            } else if btn_m || btn_r {
                                slot.camera.orbit(d);
                                cam_changed = true;
                            }
                        }
                    }
                }
            }
        }

        // 分屏相机同步
        if cam_changed && self.split_compare && self.sync_split_cameras {
            if is_secondary {
                if let Some(ref sec) = self.secondary {
                    self.primary.camera = sec.camera.clone();
                }
            } else if let Some(ref mut sec) = self.secondary {
                sec.camera = self.primary.camera.clone();
            }
        }

        // 左键单击拾取（选择零件/面 或 连续多条精确测量）
        if resp.clicked_by(egui::PointerButton::Primary) {
            self.context_menu = None;
            if let Some(pos) = resp.interact_pointer_pos() {
                let local_xy = glam::Vec2::new(pos.x - rect.min.x, pos.y - rect.min.y);
                let vp_sz = glam::Vec2::new(rect.width(), rect.height());
                let tool = self.tool;
                let slot = if is_secondary {
                    self.secondary.as_mut().unwrap()
                } else {
                    &mut self.primary
                };
                let ray = slot.camera.screen_to_ray(local_xy, vp_sz);
                let clip_eq = slot.clip.plane_equation(&slot.doc.bounds);
                if let Some(hit) = slot.picker.pick(
                    &slot.doc,
                    ray,
                    slot.explode_factor,
                    clip_eq,
                    tool == ToolMode::Measure,
                ) {
                    slot.selected_node = Some(hit.node_id);
                    slot.selected_face = hit.face_index.map(|fi| (hit.node_id, fi));
                    slot.single_info = inspect_single_hit(&slot.doc, &hit, slot.explode_factor);
                    if tool == ToolMode::Measure {
                        if let Some(a) = slot.pick_a.take() {
                            let pair = measure_pair_hits(&slot.doc, &a, &hit, slot.explode_factor);
                            let mid = slot.next_measure_id;
                            slot.next_measure_id += 1;
                            slot.measurements.push((mid, pair));
                        } else {
                            slot.pick_a = Some(hit);
                        }
                    }
                } else if tool == ToolMode::Select {
                    slot.selected_node = None;
                    slot.selected_face = None;
                    slot.single_info = None;
                }
            }
        }

        // 右键短按（位移 <= 死区，无拖拽）：稳定弹出 3D 视口零件快捷菜单
        if sec_released
            && self
                .right_press
                .as_ref()
                .is_some_and(|rp| rp.is_secondary == is_secondary)
        {
            if let Some(rp) = self.right_press.take() {
                let pos = pointer_pos.unwrap_or(rp.origin);
                let final_dist = rp.max_move_dist.max(pos.distance(rp.origin));
                if final_dist <= RIGHT_CLICK_DEADZONE_PT && rect.contains(pos) {
                    let local_xy = glam::Vec2::new(pos.x - rect.min.x, pos.y - rect.min.y);
                    let vp_sz = glam::Vec2::new(rect.width(), rect.height());
                    let slot = if is_secondary {
                        self.secondary.as_mut().unwrap()
                    } else {
                        &mut self.primary
                    };
                    let ray = slot.camera.screen_to_ray(local_xy, vp_sz);
                    let clip_eq = slot.clip.plane_equation(&slot.doc.bounds);
                    let hit = slot
                        .picker
                        .pick(&slot.doc, ray, slot.explode_factor, clip_eq, false);
                    let (hit_node, hit_info) = if let Some(h) = hit {
                        slot.selected_node = Some(h.node_id);
                        slot.selected_face = h.face_index.map(|fi| (h.node_id, fi));
                        let info = inspect_single_hit(&slot.doc, &h, slot.explode_factor);
                        slot.single_info = info.clone();
                        (Some(h.node_id), info)
                    } else {
                        (None, None)
                    };
                    self.context_menu = Some(ViewportContextMenu {
                        screen_pos: pos,
                        is_secondary,
                        hit_node,
                        hit_info,
                        opened_frame: ui.ctx().cumulative_frame_nr(),
                    });
                    ui.ctx().request_repaint();
                }
            }
        } else if !btn_r && !sec_released {
            // 防止窗口失焦时遗留未抬起的右键状态
            if self
                .right_press
                .as_ref()
                .is_some_and(|rp| rp.is_secondary == is_secondary)
            {
                self.right_press = None;
            }
        }

        // 发起 wgpu 3D 视口渲染回调
        let ppp = ui.ctx().pixels_per_point();
        let rect_px = [
            rect.min.x * ppp,
            rect.min.y * ppp,
            rect.width() * ppp,
            rect.height() * ppp,
        ];
        {
            let slot = if is_secondary {
                self.secondary.as_ref().unwrap()
            } else {
                &self.primary
            };
            let params = slot.build_render_params(
                self.style,
                self.shading,
                self.settings.dark_theme,
                self.settings.show_grid,
                false,
            );
            let cb = egui_wgpu::Callback::new_paint_callback(
                rect,
                ViewportPaintCallback {
                    renderer: Arc::clone(&self.renderer),
                    slot_id: slot.slot_id,
                    doc_version: slot.doc_version,
                    doc: Arc::clone(&slot.doc),
                    camera: slot.camera.clone(),
                    rect_px,
                    params,
                },
            );
            ui.painter().add(cb);
        }

        // 绘制全部连续 3D 测量标注的 2D 编号胶囊（位于各条测量线中点上方）
        {
            let slot = if is_secondary {
                self.secondary.as_ref().unwrap()
            } else {
                &self.primary
            };
            let painter = ui.painter_at(rect);
            for (mid, m) in &slot.measurements {
                let center3d = glam::Vec3::new(
                    ((m.p1[0] + m.p2[0]) * 0.5) as f32,
                    ((m.p1[1] + m.p2[1]) * 0.5) as f32,
                    ((m.p1[2] + m.p2[2]) * 0.5) as f32,
                );
                if let Some(sp) = slot
                    .camera
                    .world_to_screen(center3d, glam::Vec2::new(rect.width(), rect.height()))
                {
                    let screen_pt = Pos2::new(rect.min.x + sp.x, rect.min.y + sp.y - 16.0);
                    let txt = if let Some(ref rv) = m.relation_value {
                        format!("#{mid} {:.2} mm | {rv}", m.point_distance_mm)
                    } else {
                        format!("#{mid} {:.3} mm", m.point_distance_mm)
                    };
                    let galley = painter.layout_no_wrap(
                        txt,
                        egui::FontId::monospace(11.0),
                        Color32::WHITE,
                    );
                    let bg = Rect::from_center_size(screen_pt, galley.size() + Vec2::new(12.0, 7.0));
                    painter.rect_filled(
                        bg,
                        CornerRadius::same(6),
                        Color32::from_rgba_unmultiplied(29, 78, 216, 232),
                    );
                    painter.galley(bg.min + Vec2::new(6.0, 3.5), galley, Color32::WHITE);
                }
            }
        }

        // 右上角 ViewCube 交互立方体
        let preset_clicked = {
            let slot = if is_secondary {
                self.secondary.as_mut().unwrap()
            } else {
                &mut self.primary
            };
            draw_viewcube(ui, rect, slot.slot_id, &mut slot.camera, p)
        };
        if let Some(preset) = preset_clicked {
            let slot = if is_secondary {
                self.secondary.as_mut().unwrap()
            } else {
                &mut self.primary
            };
            let b = slot.doc.bounds;
            slot.camera.animate_to_preset(preset, Some(&b));
            if self.split_compare && self.sync_split_cameras {
                if is_secondary {
                    let b0 = self.primary.doc.bounds;
                    self.primary.camera.animate_to_preset(preset, Some(&b0));
                } else if let Some(ref mut sec) = self.secondary {
                    let b1 = sec.doc.bounds;
                    sec.camera.animate_to_preset(preset, Some(&b1));
                }
            }
        }

        // 分屏模式下在视口左上角显示标题胶囊 + 独立打开按钮
        if self.split_compare {
            let is_active = self.active_slot_is_secondary == is_secondary;
            let title_text = if is_secondary {
                format!("右侧对比: {}", self.secondary.as_ref().unwrap().doc.title)
            } else {
                format!("左侧基准: {}", self.primary.doc.title)
            };
            let badge_pos = Pos2::new(rect.min.x + 12.0, rect.min.y + 12.0);
            egui::Area::new(id.with("split_header"))
                .order(egui::Order::Foreground)
                .fixed_pos(badge_pos)
                .show(ui.ctx(), |ui| {
                    egui::Frame::new()
                        .fill(if p.dark {
                            Color32::from_rgba_unmultiplied(22, 26, 34, 224)
                        } else {
                            Color32::from_rgba_unmultiplied(255, 255, 255, 230)
                        })
                        .stroke(Stroke::new(
                            1.2,
                            if is_active { p.accent } else { p.border_strong },
                        ))
                        .corner_radius(CornerRadius::same(7))
                        .inner_margin(Margin::symmetric(8, 4))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(title_text)
                                        .size(11.5)
                                        .strong()
                                        .color(if is_active { p.accent_text } else { p.text_primary }),
                                );
                                if ui.small_button("换模型").clicked() {
                                    self.active_slot_is_secondary = is_secondary;
                                    self.open_file_dialog(false);
                                }
                                if !is_secondary {
                                    ui.checkbox(&mut self.sync_split_cameras, "同步视角");
                                    if ui
                                        .small_button("叠合找不同")
                                        .on_hover_text("将左右两模型叠合生成红/绿/灰 3D 差异视图")
                                        .clicked()
                                    {
                                        self.show_diff_modal = true;
                                    }
                                }
                            });
                        });
                });
        }
    }

    /// 右上角零抖动悬浮检视卡片组（位于 ViewCube 正下方，绝不挤压 3D 视口宽度）
    fn draw_floating_inspector_cards(&mut self, ctx: &egui::Context, vp_rect: Rect, p: &ThemePalette) {
        if self.zen_mode {
            // Zen 极简模式仅在左上角保留极简半透明退出胶囊
            egui::Area::new(egui::Id::new("zen3d_zen_pill"))
                .order(egui::Order::Foreground)
                .fixed_pos(Pos2::new(vp_rect.min.x + 14.0, vp_rect.min.y + 14.0))
                .show(ctx, |ui| {
                    floating_card_frame(p).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("极简审图模式").size(11.5).strong());
                            if ui.small_button("退出 (Tab)").clicked() {
                                self.zen_mode = false;
                            }
                        });
                    });
                });
            return;
        }

        let has_measure = self.tool == ToolMode::Measure
            || self.active_slot().single_info.is_some()
            || !self.active_slot().measurements.is_empty();
        let has_diff = self.active_slot().diff_stats.is_some();
        if !self.show_clip_card
            && !self.show_explode_card
            && !self.show_weight_card
            && !has_measure
            && !has_diff
        {
            return;
        }

        let card_w = 256.0_f32;
        let anchor = Pos2::new(
            (vp_rect.max.x - card_w - 14.0).max(vp_rect.min.x + 10.0),
            vp_rect.min.y + 124.0,
        );

        egui::Area::new(egui::Id::new("zen3d_floating_cards"))
            .order(egui::Order::Foreground)
            .fixed_pos(anchor)
            .show(ctx, |ui| {
                ui.set_width(card_w);
                ui.spacing_mut().item_spacing.y = 8.0;

                // 0. 3D 叠合差异统计卡
                if let Some(stats) = self.active_slot().diff_stats.clone() {
                    floating_card_frame(p).show(ui, |ui| {
                        ui.label(
                            egui::RichText::new("3D 叠合差异分析")
                                .size(12.0)
                                .strong()
                                .color(p.text_primary),
                        );
                        ui.separator();
                        kv_row(ui, p, "比对容差", &format!("{:.2} mm", stats.tolerance_mm));
                        kv_row(ui, p, "最大表面偏差", &format!("{:.2} mm", stats.max_deviation_mm));
                        kv_row(ui, p, "变更面片占比", &format!("{:.1}%", stats.changed_ratio_percent()));
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(format!("灰未变 {}", stats.unchanged_tris)).size(10.5).color(p.text_secondary));
                            ui.label(egui::RichText::new(format!("绿新增 {}", stats.added_tris)).size(10.5).color(Color32::from_rgb(22, 163, 74)));
                            ui.label(egui::RichText::new(format!("红删除 {}", stats.removed_tris)).size(10.5).color(Color32::from_rgb(220, 38, 38)));
                        });
                    });
                }

                // 1. 精确测量与多条标注列表卡
                if has_measure {
                    floating_card_frame(p).show(ui, |ui| {
                        let m_count = self.active_slot().measurements.len();
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(if m_count > 0 {
                                    format!("几何测量 ({m_count} 条)")
                                } else {
                                    "几何测量与点选检视".to_string()
                                })
                                .size(12.0)
                                .strong()
                                .color(p.text_primary),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("清空").clicked() {
                                    self.active_slot_mut().clear_measurements();
                                }
                                if m_count > 0 && ui.small_button("全复制").clicked() {
                                    let lines: Vec<String> = self
                                        .active_slot()
                                        .measurements
                                        .iter()
                                        .map(|(id, m)| {
                                            format!(
                                                "#{id} 距离: {:.3} mm (ΔX={:.2}, ΔY={:.2}, ΔZ={:.2}){}",
                                                m.point_distance_mm,
                                                m.delta_xyz_mm[0],
                                                m.delta_xyz_mm[1],
                                                m.delta_xyz_mm[2],
                                                m.relation_label
                                                    .as_ref()
                                                    .zip(m.relation_value.as_ref())
                                                    .map(|(l, v)| format!(" | {l}: {v}"))
                                                    .unwrap_or_default()
                                            )
                                        })
                                        .collect();
                                    if let Ok(mut cb) = arboard::Clipboard::new() {
                                        let _ = cb.set_text(lines.join("\n"));
                                        self.set_toast(format!("已复制全部 {m_count} 条测量结果到剪贴板"));
                                    }
                                }
                            });
                        });
                        ui.separator();

                        if m_count > 0 {
                            let list = self.active_slot().measurements.clone();
                            let mut remove_id = None;
                            egui::ScrollArea::vertical()
                                .max_height(150.0)
                                .show(ui, |ui| {
                                    for (id, m) in &list {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                egui::RichText::new(format!("#{id} {:.3} mm", m.point_distance_mm))
                                                    .size(11.5)
                                                    .strong()
                                                    .color(p.text_primary),
                                            );
                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                if ui.small_button("×").on_hover_text("删除此条标注").clicked() {
                                                    remove_id = Some(*id);
                                                }
                                                if ui.small_button("复制").clicked() {
                                                    let s = format!(
                                                        "#{id} {:.3} mm (ΔX={:.2}, ΔY={:.2}, ΔZ={:.2}){}",
                                                        m.point_distance_mm,
                                                        m.delta_xyz_mm[0],
                                                        m.delta_xyz_mm[1],
                                                        m.delta_xyz_mm[2],
                                                        m.relation_label
                                                            .as_ref()
                                                            .zip(m.relation_value.as_ref())
                                                            .map(|(l, v)| format!(" | {l}: {v}"))
                                                            .unwrap_or_default()
                                                    );
                                                    if let Ok(mut cb) = arboard::Clipboard::new() {
                                                        let _ = cb.set_text(s);
                                                        self.set_toast(format!("已复制 #{id} 测量结果"));
                                                    }
                                                }
                                            });
                                        });
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "  ΔX {:.2} · ΔY {:.2} · ΔZ {:.2}{}",
                                                m.delta_xyz_mm[0],
                                                m.delta_xyz_mm[1],
                                                m.delta_xyz_mm[2],
                                                m.relation_label
                                                    .as_ref()
                                                    .zip(m.relation_value.as_ref())
                                                    .map(|(l, v)| format!(" | {l} {v}"))
                                                    .unwrap_or_default()
                                            ))
                                            .size(10.5)
                                            .color(p.accent_text),
                                        );
                                    }
                                });
                            if let Some(rid) = remove_id {
                                self.active_slot_mut()
                                    .measurements
                                    .retain(|(id, _)| *id != rid);
                            }
                        }

                        if let Some(ref info) = self.active_slot().single_info.clone() {
                            if m_count > 0 {
                                ui.separator();
                            }
                            kv_row(ui, p, "所属零件", &truncate_str(&info.part_name, 16));
                            kv_row(ui, p, "几何面类型", &info.surface_label);
                            if let Some(d) = info.diameter_mm {
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new("精确直径 / 半径").size(11.5).color(p.accent_text));
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        ui.label(
                                            egui::RichText::new(format!("Ø{d:.2} / R{:.2} mm", d * 0.5))
                                                .size(12.0)
                                                .strong()
                                                .color(p.accent_text),
                                        );
                                    });
                                });
                            }
                            if let Some(area) = info.face_area_mm2 {
                                kv_row(ui, p, "曲面面积", &format!("{area:.2} mm²"));
                            }
                            if let Some(elen) = info.edge_length_mm {
                                kv_row(ui, p, "靠近特征边长", &format!("{elen:.2} mm"));
                            }
                            if self.tool == ToolMode::Measure {
                                let tip = if self.active_slot().pick_a.is_some() {
                                    "已定起点，请点击第二点完成此条测量"
                                } else {
                                    "可继续点击两点添加下一条 3D 尺寸标注"
                                };
                                ui.label(egui::RichText::new(tip).size(10.5).color(p.text_muted));
                            }
                        } else if m_count == 0 {
                            ui.label(
                                egui::RichText::new("点击模型任意面、圆孔或顶点直读孔径；测量模式下可连续添加多条 3D 尺寸标注。")
                                    .size(11.0)
                                    .color(p.text_secondary),
                            );
                        }
                    });
                }

                // 2. XYZ 实心动态剖切卡
                if self.show_clip_card {
                    floating_card_frame(p).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("XYZ 动态剖切").size(12.0).strong());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.checkbox(&mut self.active_slot_mut().clip.enabled, "启用");
                            });
                        });
                        ui.horizontal(|ui| {
                            let cur_ax = self.active_slot().clip.axis;
                            for ax in [ClipAxis::X, ClipAxis::Y, ClipAxis::Z] {
                                if segment_tab(ui, p, cur_ax == ax, ax.label()).clicked() {
                                    let slot = self.active_slot_mut();
                                    slot.clip.axis = ax;
                                    slot.clip.enabled = true;
                                }
                            }
                        });
                        let slot = self.active_slot_mut();
                        ui.add(
                            egui::Slider::new(&mut slot.clip.ratio, 0.02..=0.98)
                                .text("剖切位置"),
                        );
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut slot.clip.invert, "反向剖切");
                            ui.checkbox(&mut slot.clip.show_cap, "实心斜线封盖");
                        });
                    });
                }

                // 3. 装配体一键爆炸图卡
                if self.show_explode_card {
                    floating_card_frame(p).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("装配体爆炸视图").size(12.0).strong());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("复位").clicked() {
                                    self.active_slot_mut().explode_factor = 0.0;
                                }
                            });
                        });
                        let slot = self.active_slot_mut();
                        ui.add(
                            egui::Slider::new(&mut slot.explode_factor, 0.0..=1.0)
                                .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
                        );
                    });
                }

                // 4. 包络盒尺寸 & 材质重量一键估算卡（机械报价神器）
                if self.show_weight_card {
                    floating_card_frame(p).show(ui, |ui| {
                        let sel_node = self.active_slot().selected_node;
                        let scope_lbl = if sel_node.is_some() {
                            "选中件包络与重量"
                        } else {
                            "整机包络与重量估算"
                        };
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(scope_lbl).size(12.0).strong());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.checkbox(&mut self.active_slot_mut().show_bounds, "线框");
                            });
                        });
                        ui.separator();

                        let mass = self.active_slot().doc.visible_mass_summary(sel_node);
                        let sz = mass.bounds.size();
                        kv_row(
                            ui,
                            p,
                            "包络 L×W×H",
                            &format!("{:.1} × {:.1} × {:.1} mm", sz.x, sz.y, sz.z),
                        );
                        kv_row(
                            ui,
                            p,
                            "净体积",
                            &format!("{:.2} cm³", mass.volume_mm3 / 1000.0),
                        );
                        kv_row(
                            ui,
                            p,
                            "表面积",
                            &format!("{:.2} cm²", mass.surface_area_mm2 / 100.0),
                        );

                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("材质").size(11.0).color(p.text_secondary));
                            let cur_label = if self.use_custom_density {
                                format!("自定义 ({:.2})", self.settings.custom_density)
                            } else {
                                MATERIAL_PRESETS
                                    .get(self.settings.material_index)
                                    .map(|m| m.name.to_string())
                                    .unwrap_or_else(|| "碳钢".to_string())
                            };
                            egui::ComboBox::from_id_salt("zen3d_mat_combo")
                                .width(172.0)
                                .selected_text(cur_label)
                                .show_ui(ui, |ui| {
                                    for (i, preset) in MATERIAL_PRESETS.iter().enumerate() {
                                        if ui
                                            .selectable_label(
                                                !self.use_custom_density
                                                    && self.settings.material_index == i,
                                                format!("{} ({:.2})", preset.name, preset.density_g_cm3),
                                            )
                                            .clicked()
                                        {
                                            self.use_custom_density = false;
                                            self.settings.material_index = i;
                                            self.settings.save();
                                        }
                                    }
                                    if ui
                                        .selectable_label(self.use_custom_density, "自定义密度...")
                                        .clicked()
                                    {
                                        self.use_custom_density = true;
                                    }
                                });
                        });

                        if self.use_custom_density {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("密度 g/cm³").size(11.0).color(p.text_secondary));
                                if ui
                                    .add(
                                        egui::TextEdit::singleline(&mut self.custom_density_text)
                                            .desired_width(80.0),
                                    )
                                    .changed()
                                {
                                    if let Ok(v) = self.custom_density_text.trim().parse::<f64>() {
                                        self.settings.custom_density = v.clamp(0.05, 30.0);
                                        self.settings.save();
                                    }
                                }
                            });
                        }

                        let grams = estimate_weight_grams(mass.volume_mm3, self.current_density());
                        let weight_str = if !mass.is_solid_volume {
                            "开放薄壁曲面（无封闭体积）".to_string()
                        } else if grams >= 1000.0 {
                            format!("{:.3} kg ({:.1} g)", grams / 1000.0, grams)
                        } else {
                            format!("{:.2} g", grams)
                        };
                        ui.add_space(2.0);
                        egui::Frame::new()
                            .fill(p.accent_soft)
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(8, 5))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new("预估重量").size(11.5).color(p.accent_text));
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        ui.label(
                                            egui::RichText::new(weight_str)
                                                .size(12.5)
                                                .strong()
                                                .color(p.accent_text),
                                        );
                                    });
                                });
                            });
                        ui.add_space(4.0);
                        if ui
                            .add_sized(
                                [ui.available_width(), 24.0],
                                egui::Button::new(
                                    egui::RichText::new("导出装配体 BOM 重量表 (CSV)")
                                        .size(11.5)
                                        .color(p.text_primary),
                                ),
                            )
                            .on_hover_text("导出含零件数量、包络尺寸、体积与重量的 Excel 表格")
                            .clicked()
                        {
                            self.export_bom_dialog();
                        }
                    });
                }
            });
    }

    /// 3D 视口右键快捷上下文菜单（零件隐藏/孤立/半透明/聚焦/复制名称）
    fn draw_context_menu(&mut self, ctx: &egui::Context, p: &ThemePalette) {
        let Some(menu) = self.context_menu.clone() else {
            return;
        };
        let mut close = false;
        let area_resp = egui::Area::new(egui::Id::new("zen3d_viewport_context_menu"))
            .order(egui::Order::Foreground)
            .constrain(true)
            .fade_in(false)
            .fixed_pos(menu.screen_pos)
            .show(ctx, |ui| {
                floating_card_frame(p).show(ui, |ui| {
                    ui.set_width(196.0);
                    ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
                        let menu_btn = |ui: &mut egui::Ui, label: &str| {
                            ui.add(
                                egui::Button::new(egui::RichText::new(label).size(12.0))
                                    .frame_when_inactive(false)
                                    .min_size(Vec2::new(196.0, 24.0)),
                            )
                        };
                        if let Some(nid) = menu.hit_node {
                            let slot_ref = if menu.is_secondary {
                                self.secondary.as_ref().unwrap_or(&self.primary)
                            } else {
                                &self.primary
                            };
                            let node_name = slot_ref
                                .doc
                                .nodes
                                .get(nid)
                                .map(|n| n.name.clone())
                                .unwrap_or_else(|| "零件".to_string());
                            let cur_opacity = slot_ref
                                .doc
                                .nodes
                                .get(nid)
                                .map(|n| n.opacity)
                                .unwrap_or(1.0);
                            let is_iso = slot_ref.isolated_node == Some(nid);

                            ui.label(
                                egui::RichText::new(truncate_by_width(&node_name, 180.0))
                                    .size(11.5)
                                    .strong()
                                    .color(p.accent_text),
                            );
                            if let Some(ref info) = menu.hit_info {
                                let sub = if let Some(d) = info.diameter_mm {
                                    format!("{} · Ø{d:.2} mm", info.surface_label)
                                } else {
                                    info.surface_label.clone()
                                };
                                ui.label(egui::RichText::new(sub).size(10.5).color(p.text_muted));
                            }
                            ui.separator();

                            if menu_btn(ui, "隐藏此零件").clicked() {
                                let slot = if menu.is_secondary {
                                    self.secondary.as_mut().unwrap()
                                } else {
                                    &mut self.primary
                                };
                                slot.mutate_doc(|d| {
                                    if let Some(n) = d.nodes.get_mut(nid) {
                                        n.visible = false;
                                    }
                                });
                                close = true;
                            }
                            if menu_btn(
                                ui,
                                if is_iso { "取消孤立（恢复原显隐）" } else { "孤立显示此零件" },
                            )
                            .clicked()
                            {
                                let slot = if menu.is_secondary {
                                    self.secondary.as_mut().unwrap()
                                } else {
                                    &mut self.primary
                                };
                                slot.toggle_isolate(nid);
                                close = true;
                            }
                            let is_semi = cur_opacity < 0.8;
                            if menu_btn(
                                ui,
                                if is_semi { "恢复 100% 不透明" } else { "设为 30% 半透明透视" },
                            )
                            .clicked()
                            {
                                let slot = if menu.is_secondary {
                                    self.secondary.as_mut().unwrap()
                                } else {
                                    &mut self.primary
                                };
                                let target_op = if is_semi { 1.0 } else { 0.30 };
                                slot.mutate_doc(|d| set_subtree_opacity(d, nid, target_op));
                                close = true;
                            }
                            if menu_btn(ui, "聚焦缩放此零件").clicked() {
                                let slot = if menu.is_secondary {
                                    self.secondary.as_mut().unwrap()
                                } else {
                                    &mut self.primary
                                };
                                let mass = slot.doc.visible_mass_summary(Some(nid));
                                if mass.bounds.is_valid() {
                                    slot.camera.fit_bounds(&mass.bounds, true);
                                }
                                close = true;
                            }
                            if menu_btn(ui, "复制零件名称").clicked() {
                                if let Ok(mut cb) = arboard::Clipboard::new() {
                                    let _ = cb.set_text(node_name.clone());
                                    self.set_toast(format!("已复制零件名: {node_name}"));
                                }
                                close = true;
                            }
                        } else {
                            ui.label(egui::RichText::new("视口快捷操作").size(11.0).color(p.text_muted));
                            ui.separator();
                            if menu_btn(ui, "显示全部零件").clicked() {
                                self.active_slot_mut().show_all_and_clear_isolate();
                                close = true;
                            }
                            if menu_btn(ui, "居中适应模型 (F)").clicked() {
                                let b = self.active_slot().doc.bounds;
                                self.active_slot_mut().camera.fit_bounds(&b, true);
                                close = true;
                            }
                            if menu_btn(ui, "等轴测标准视角 (7)").clicked() {
                                let b = self.active_slot().doc.bounds;
                                self.active_slot_mut()
                                    .camera
                                    .animate_to_preset(ViewPreset::Iso, Some(&b));
                                close = true;
                            }
                            if menu_btn(ui, "清空全部测量标注").clicked() {
                                self.active_slot_mut().clear_measurements();
                                close = true;
                            }
                            if menu_btn(ui, "复制 1080P 透明底截图").clicked() {
                                self.copy_screenshot_to_clipboard(true);
                                close = true;
                            }
                        }
                    });
                });
            })
            .response;

        // 严禁在菜单刚刚打开的同一帧触发外部点击关闭（避免右键抬起同帧导致菜单瞬闪消失）
        let clicked_outside = if ctx.cumulative_frame_nr() > menu.opened_frame {
            ctx.input(|i| {
                if !i.pointer.any_pressed() {
                    return false;
                }
                match i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()) {
                    Some(pt) => !area_resp.rect.expand(2.0).contains(pt),
                    None => true,
                }
            })
        } else {
            false
        };

        if close || clicked_outside {
            self.context_menu = None;
        }
    }

    fn draw_modals(&mut self, ctx: &egui::Context, p: &ThemePalette) {
        if self.show_export_modal {
            let mut open = self.show_export_modal;
            egui::Window::new("格式转换与高清导出")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.set_min_width(340.0);
                    ui.label(
                        egui::RichText::new("导出可见 3D 模型（自动保留当前装配显隐与爆炸状态）")
                            .size(12.0)
                            .color(p.text_secondary),
                    );
                    ui.add_space(6.0);
                    for fmt in [
                        ExportFormat::StlBinary,
                        ExportFormat::Obj,
                        ExportFormat::ThreeMf,
                        ExportFormat::Glb,
                    ] {
                        ui.radio_value(&mut self.export_format, fmt, fmt.label());
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("导出 3D 文件...").clicked() {
                            let ext = self.export_format.extension();
                            let stem = self
                                .active_slot()
                                .doc
                                .title
                                .split('.')
                                .next()
                                .unwrap_or("zen3d_export");
                            if let Some(path) = rfd::FileDialog::new()
                                .set_file_name(format!("{stem}.{ext}"))
                                .add_filter(self.export_format.label(), &[ext])
                                .save_file()
                            {
                                let slot = self.active_slot();
                                match export_scene(
                                    &slot.doc,
                                    &path,
                                    self.export_format,
                                    slot.explode_factor,
                                ) {
                                    Ok(()) => self.set_toast(format!("已导出: {}", path.display())),
                                    Err(e) => self.set_toast(format!("导出失败: {e}")),
                                }
                            }
                        }
                        if ui.button("导出 2K 透明底 PNG").clicked() {
                            self.export_png_dialog(true);
                        }
                        if ui.button("导出 2K 带背景 PNG").clicked() {
                            self.export_png_dialog(false);
                        }
                    });
                    ui.separator();
                    if ui.button("导出装配体 BOM 尺寸与重量汇总表 (.csv / Excel)...").clicked() {
                        self.export_bom_dialog();
                    }
                });
            self.show_export_modal = open;
        }

        if self.show_diff_modal {
            let mut open = self.show_diff_modal;
            let mut run_split_diff = false;
            let mut run_file_diff = false;
            let mut run_demo = false;
            egui::Window::new("双模型 3D 叠合找不同 (Diff Overlay)")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.set_min_width(390.0);
                    ui.label(
                        egui::RichText::new("灰 = 未变更 · 绿 = 新版新增/凸起 · 红 = 旧版删除/削减")
                            .size(11.5)
                            .color(p.text_secondary),
                    );
                    ui.add_space(6.0);

                    if self.split_compare && self.secondary.is_some() {
                        if ui
                            .button("一键叠合当前分屏的「左侧旧版 vs 右侧新版」")
                            .clicked()
                        {
                            run_split_diff = true;
                        }
                        ui.separator();
                    }

                    ui.horizontal(|ui| {
                        ui.label("旧版基准 A:");
                        let lbl = self
                            .diff_base_path
                            .as_ref()
                            .and_then(|x| x.file_name())
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_else(|| "（默认使用当前主模型）".to_string());
                        ui.label(egui::RichText::new(truncate_str(&lbl, 24)).color(p.text_primary));
                        if ui.button("选择...").clicked() {
                            if let Some(f) = rfd::FileDialog::new()
                                .add_filter("3D 模型", &["step", "stp", "iges", "igs", "stl", "obj", "3mf", "ply", "glb", "gltf"])
                                .pick_file()
                            {
                                self.diff_base_path = Some(f);
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("新版对比 B:");
                        let lbl = self
                            .diff_target_path
                            .as_ref()
                            .and_then(|x| x.file_name())
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_else(|| "请选择改版 3D 文件".to_string());
                        ui.label(egui::RichText::new(truncate_str(&lbl, 24)).color(p.text_primary));
                        if ui.button("选择...").clicked() {
                            if let Some(f) = rfd::FileDialog::new()
                                .add_filter("3D 模型", &["step", "stp", "iges", "igs", "stl", "obj", "3mf", "ply", "glb", "gltf"])
                                .pick_file()
                            {
                                self.diff_target_path = Some(f);
                            }
                        }
                    });

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label("对齐方式:");
                        for mode in [DiffAlignMode::WorldOrigin, DiffAlignMode::BoundingCenter] {
                            ui.radio_value(&mut self.diff_align, mode, mode.label());
                        }
                    });
                    ui.add(
                        egui::Slider::new(&mut self.diff_tol_mm, 0.05..=2.0)
                            .text("偏差判定容差 (mm)"),
                    );

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(self.diff_target_path.is_some(), egui::Button::new("开始 3D 叠合比对"))
                            .clicked()
                        {
                            run_file_diff = true;
                        }
                        if ui.button("体验内置改版对比演示").clicked() {
                            run_demo = true;
                        }
                    });
                });
            self.show_diff_modal = open;

            if run_split_diff {
                if let Some(ref sec) = self.secondary {
                    let base = (*self.primary.doc).clone();
                    let target = (*sec.doc).clone();
                    self.apply_3d_diff_result(&base, &target);
                    self.show_diff_modal = false;
                }
            } else if run_demo {
                self.run_demo_3d_diff();
                self.show_diff_modal = false;
            } else if run_file_diff {
                let base_res = if let Some(ref bp) = self.diff_base_path {
                    cad3d_core::load_file(bp)
                } else {
                    Ok((*self.primary.doc).clone())
                };
                let target_res = self
                    .diff_target_path
                    .as_ref()
                    .ok_or_else(|| cad3d_core::CoreError::Parse("未选择新版文件".into()))
                    .and_then(|tp| cad3d_core::load_file(tp));
                match (base_res, target_res) {
                    (Ok(b), Ok(t)) => {
                        self.apply_3d_diff_result(&b, &t);
                        self.show_diff_modal = false;
                    }
                    (Err(e), _) | (_, Err(e)) => self.set_toast(format!("3D 比对加载失败: {e}")),
                }
            }
        }

        self.draw_about_dialog(ctx, p);
    }

    fn draw_about_dialog(&mut self, ctx: &egui::Context, p: &ThemePalette) {
        if !self.show_about_modal {
            return;
        }
        let dark = self.settings.dark_theme;
        let backdrop = if dark {
            Color32::from_rgba_unmultiplied(0, 0, 0, 128)
        } else {
            Color32::from_rgba_unmultiplied(15, 23, 42, 72)
        };
        let card_shadow = egui::epaint::Shadow {
            offset: [0, 12],
            blur: 32,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, if dark { 150 } else { 42 }),
        };
        let modal_frame = egui::Frame::new()
            .fill(p.surface_elevated)
            .stroke(Stroke::new(1.0, p.border_strong))
            .corner_radius(CornerRadius::same(12))
            .shadow(card_shadow)
            .inner_margin(Margin::same(18));

        let mut close_now = false;
        let modal = egui::Modal::new(egui::Id::new("about_zen3d_modal"))
            .frame(modal_frame)
            .backdrop_color(backdrop)
            .show(ctx, |ui| {
                ui.set_width(430.0);

                // 顶栏：左侧「关于 / 快捷键」双标签胶囊，右侧极简关闭按钮
                ui.horizontal(|ui| {
                    egui::Frame::new()
                        .fill(p.surface_subtle)
                        .corner_radius(CornerRadius::same(7))
                        .inner_margin(Margin::symmetric(3, 2))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            if segment_tab(ui, p, self.about_tab == AboutTab::About, "关于")
                                .clicked()
                            {
                                self.about_tab = AboutTab::About;
                            }
                            if segment_tab(ui, p, self.about_tab == AboutTab::Shortcuts, "快捷键")
                                .clicked()
                            {
                                self.about_tab = AboutTab::Shortcuts;
                            }
                        });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if mini_icon_btn(ui, p, "×", false, "关闭 (Esc)").clicked() {
                            close_now = true;
                        }
                    });
                });

                ui.add_space(14.0);

                match self.about_tab {
                    AboutTab::About => {
                        // 1. 品牌标识头：内嵌高清 Logo + Zen3D + 版本/协议胶囊 + 一句话产品定位
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 14.0;
                            self.paint_brand_icon(ui, p, 52.0);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 5.0;
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 7.0;
                                    ui.label(
                                        egui::RichText::new("Zen3D")
                                            .size(20.0)
                                            .strong()
                                            .color(p.text_primary),
                                    );
                                    paint_pill(
                                        ui,
                                        p.accent_soft,
                                        Some(p.accent_border),
                                        p.accent_text,
                                        APP_VERSION,
                                    );
                                    paint_pill(
                                        ui,
                                        p.surface_subtle,
                                        Some(p.border),
                                        p.text_secondary,
                                        APP_LICENSE,
                                    );
                                });
                                ui.label(
                                    egui::RichText::new(APP_TAGLINE)
                                        .size(13.0)
                                        .color(p.text_secondary),
                                );
                            });
                        });

                        ui.add_space(16.0);

                        // 2. 信息卡片（3 行标准栏：开源仓库 / 问题反馈 / 手动检查更新）
                        egui::Frame::new()
                            .fill(p.surface_subtle)
                            .stroke(Stroke::new(1.0, p.border))
                            .corner_radius(CornerRadius::same(9))
                            .inner_margin(Margin::symmetric(12, 10))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 8.0;

                                // 行 1：开源仓库 + 复制按钮
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new("开源仓库")
                                            .size(12.0)
                                            .color(p.text_muted),
                                    );
                                    ui.add_space(6.0);
                                    let link = ui
                                        .add(
                                            egui::Label::new(
                                                egui::RichText::new("github.com/alaonx/Zen3D")
                                                    .size(12.5)
                                                    .color(p.accent_text),
                                            )
                                            .sense(Sense::click()),
                                        )
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .on_hover_text(format!("在浏览器中打开 {}", GITHUB_REPO_URL));
                                    if link.clicked() {
                                        open_external_url(GITHUB_REPO_URL);
                                        self.set_toast("正在浏览器打开 GitHub 开源仓库");
                                    }
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui
                                                .add(
                                                    egui::Button::new(
                                                        egui::RichText::new("复制")
                                                            .size(11.5)
                                                            .color(p.text_secondary),
                                                    )
                                                    .min_size(Vec2::new(46.0, 22.0)),
                                                )
                                                .on_hover_text("复制 GitHub 仓库地址")
                                                .clicked()
                                            {
                                                if let Ok(mut cb) = arboard::Clipboard::new() {
                                                    let _ = cb.set_text(GITHUB_REPO_URL.to_string());
                                                    self.set_toast(format!(
                                                        "已复制仓库地址: {}",
                                                        GITHUB_REPO_URL
                                                    ));
                                                }
                                            }
                                        },
                                    );
                                });

                                ui.separator();

                                // 行 2：问题反馈 (GitHub Issues)
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new("问题反馈")
                                            .size(12.0)
                                            .color(p.text_muted),
                                    );
                                    ui.add_space(6.0);
                                    let issue_link = ui
                                        .add(
                                            egui::Label::new(
                                                egui::RichText::new(
                                                    "GitHub Issues · 反馈模型问题或建议",
                                                )
                                                .size(12.5)
                                                .color(p.accent_text),
                                            )
                                            .sense(Sense::click()),
                                        )
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .on_hover_text(format!(
                                            "在浏览器中打开 {}",
                                            GITHUB_ISSUES_URL
                                        ));
                                    if issue_link.clicked() {
                                        open_external_url(GITHUB_ISSUES_URL);
                                        self.set_toast("正在浏览器打开 GitHub Issues");
                                    }
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                egui::RichText::new("↗")
                                                    .size(12.0)
                                                    .color(p.text_muted),
                                            );
                                        },
                                    );
                                });

                                ui.separator();

                                // 行 3：纯手动检查更新（平时零联网，仅点击触发）
                                let mut trigger_check = false;
                                let mut open_download: Option<String> = None;
                                let mut release_summary: Option<String> = None;

                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new("版本更新")
                                            .size(12.0)
                                            .color(p.text_muted),
                                    );
                                    ui.add_space(6.0);
                                    match &self.update_state {
                                        UpdateUiState::Idle => {
                                            ui.label(
                                                egui::RichText::new(format!(
                                                    "当前 {}",
                                                    APP_VERSION
                                                ))
                                                .size(12.0)
                                                .color(p.text_secondary),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if ui
                                                        .add(
                                                            egui::Button::new(
                                                                egui::RichText::new("检查更新")
                                                                    .size(11.5)
                                                                    .color(p.text_primary),
                                                            )
                                                            .min_size(Vec2::new(64.0, 22.0)),
                                                        )
                                                        .on_hover_text(
                                                            "手动查询 GitHub Releases 是否有新版本（不会在后台自动联网）",
                                                        )
                                                        .clicked()
                                                    {
                                                        trigger_check = true;
                                                    }
                                                },
                                            );
                                        }
                                        UpdateUiState::Checking => {
                                            ui.spinner();
                                            ui.label(
                                                egui::RichText::new("正在检查 GitHub 最新版本...")
                                                    .size(12.0)
                                                    .color(p.text_secondary),
                                            );
                                        }
                                        UpdateUiState::Done(UpdateCheckResult::UpToDate {
                                            latest_tag,
                                        }) => {
                                            let msg = match latest_tag {
                                                Some(tag) => format!("已是最新版本 ({})", tag),
                                                None => "已是最新版本".to_string(),
                                            };
                                            ui.label(
                                                egui::RichText::new(msg)
                                                    .size(12.0)
                                                    .color(p.success),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if ui
                                                        .add(
                                                            egui::Button::new(
                                                                egui::RichText::new("重新检查")
                                                                    .size(11.5)
                                                                    .color(p.text_secondary),
                                                            )
                                                            .min_size(Vec2::new(64.0, 22.0)),
                                                        )
                                                        .clicked()
                                                    {
                                                        trigger_check = true;
                                                    }
                                                },
                                            );
                                        }
                                        UpdateUiState::Done(UpdateCheckResult::Available(info)) => {
                                            release_summary = info.summary.clone();
                                            ui.label(
                                                egui::RichText::new(format!(
                                                    "发现新版本 {}",
                                                    info.tag_name
                                                ))
                                                .size(12.5)
                                                .strong()
                                                .color(p.accent_text),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if ui
                                                        .add(
                                                            egui::Button::new(
                                                                egui::RichText::new("前往下载 ↗")
                                                                    .size(11.5)
                                                                    .strong()
                                                                    .color(p.accent_text),
                                                            )
                                                            .fill(p.accent_soft)
                                                            .stroke(Stroke::new(
                                                                1.0,
                                                                p.accent_border,
                                                            ))
                                                            .min_size(Vec2::new(76.0, 22.0)),
                                                        )
                                                        .on_hover_text(&info.html_url)
                                                        .clicked()
                                                    {
                                                        open_download = Some(info.html_url.clone());
                                                    }
                                                },
                                            );
                                        }
                                        UpdateUiState::Done(UpdateCheckResult::Failed(err)) => {
                                            let err_w = (ui.available_width() - 62.0).max(80.0);
                                            ui.allocate_ui_with_layout(
                                                Vec2::new(err_w, 20.0),
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(err)
                                                                .size(11.5)
                                                                .color(p.danger),
                                                        )
                                                        .truncate(),
                                                    )
                                                    .on_hover_text(err);
                                                },
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if ui
                                                        .add(
                                                            egui::Button::new(
                                                                egui::RichText::new("重试")
                                                                    .size(11.5)
                                                                    .color(p.text_secondary),
                                                            )
                                                            .min_size(Vec2::new(46.0, 22.0)),
                                                        )
                                                        .clicked()
                                                    {
                                                        trigger_check = true;
                                                    }
                                                },
                                            );
                                        }
                                    }
                                });

                                if let Some(summary) = release_summary {
                                    ui.add_space(4.0);
                                    egui::Frame::new()
                                        .fill(p.surface_elevated)
                                        .stroke(Stroke::new(1.0, p.border))
                                        .corner_radius(CornerRadius::same(6))
                                        .inner_margin(Margin::symmetric(9, 6))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.label(
                                                egui::RichText::new(summary)
                                                    .size(11.5)
                                                    .color(p.text_secondary),
                                            );
                                        });
                                }

                                if trigger_check {
                                    self.start_update_check(ctx);
                                }
                                if let Some(url) = open_download {
                                    open_external_url(&url);
                                    self.set_toast("正在浏览器打开 GitHub Releases 下载页");
                                }
                            });

                        ui.add_space(10.0);

                        // 3. 双核引擎运行状态条
                        egui::Frame::new()
                            .fill(p.surface_subtle)
                            .stroke(Stroke::new(1.0, p.border))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new("引擎内核")
                                            .size(12.0)
                                            .color(p.text_muted),
                                    );
                                    ui.add_space(6.0);
                                    if self.kernel_status.available {
                                        let hover_tip = match (
                                            self.kernel_status.version.as_deref(),
                                            self.kernel_status.library_path.as_ref(),
                                        ) {
                                            (Some(v), Some(lp)) => {
                                                format!("版本: {v}\n动态库: {}", lp.display())
                                            }
                                            (_, Some(lp)) => format!("动态库: {}", lp.display()),
                                            (Some(v), None) => format!("版本: {v}"),
                                            (None, None) => {
                                                "已动态加载 OCCT 工业级 STEP / IGES / BREP 内核"
                                                    .to_string()
                                            }
                                        };
                                        let resp = ui
                                            .horizontal(|ui| {
                                                paint_pill(
                                                    ui,
                                                    p.success.gamma_multiply(0.16),
                                                    Some(p.success.gamma_multiply(0.45)),
                                                    p.success,
                                                    "OCCT 工业动态内核 (Full)",
                                                );
                                            })
                                            .response;
                                        resp.on_hover_text(hover_tip);
                                    } else {
                                        let resp = ui
                                            .horizontal(|ui| {
                                                paint_pill(
                                                    ui,
                                                    p.accent_soft,
                                                    Some(p.accent_border),
                                                    p.accent_text,
                                                    "纯 Rust 轻量内核 (Lite)",
                                                );
                                            })
                                            .response;
                                        resp.on_hover_text(
                                            "已内置 STL / OBJ / PLY / 3MF / glTF 与基础 STEP 解析；将 zen3d_occt.dll 置于程序同级目录重启即可激活 Full 工业级 STEP / IGES / BREP 内核",
                                        );
                                    }
                                });
                            });

                        ui.add_space(12.0);

                        // 4. 底栏绿点本地离线隐私承诺
                        ui.horizontal(|ui| {
                            let (dot_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                            ui.painter()
                                .circle_filled(dot_rect.center(), 3.2, p.success);
                            ui.label(
                                egui::RichText::new(APP_PRIVACY_NOTE)
                                    .size(12.0)
                                    .color(p.text_secondary),
                            );
                        });
                    }
                    AboutTab::Shortcuts => {
                        let sections: &[(&str, &[(&str, &str)])] = &[
                            (
                                "视图与投影",
                                &[
                                    ("1 – 6", "前 / 后 / 右 / 左 / 顶 / 底 标准六视图"),
                                    ("7 / F", "等轴测标准视图 / 居中适应模型"),
                                    ("P / L", "切换 透视与正交投影 / 显隐左侧装配树"),
                                ],
                            ),
                            (
                                "测量、对比与剖切",
                                &[
                                    ("V / D", "切换 选择 / 精确测量 模式"),
                                    ("Ctrl+B", "开启或关闭 左右双视口分屏对比"),
                                    ("右键零件", "隐藏 / 孤立 / 半透明 / 聚焦 / 复制名称"),
                                    ("顶栏 剖切 / 爆炸", "XYZ 实心斜线剖切 / 一键可逆爆炸图"),
                                ],
                            ),
                            (
                                "高清截图与极简模式",
                                &[
                                    ("Ctrl+C", "复制 1080P 高清视图到剪贴板"),
                                    ("Ctrl+Shift+C", "复制 1080P 纯透明底 PNG 到剪贴板"),
                                    ("Tab / F11", "进入或退出 无干扰极简模式 (Zen Mode)"),
                                    ("Esc", "清除测量标注、关闭弹窗或退出极简模式"),
                                ],
                            ),
                        ];

                        ui.spacing_mut().item_spacing.y = 10.0;
                        for (title, rows) in sections {
                            ui.label(
                                egui::RichText::new(*title)
                                    .size(12.0)
                                    .strong()
                                    .color(p.text_secondary),
                            );
                            egui::Frame::new()
                                .fill(p.surface_subtle)
                                .stroke(Stroke::new(1.0, p.border))
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(Margin::symmetric(10, 7))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.spacing_mut().item_spacing.y = 5.0;
                                    for (keys, desc) in *rows {
                                        ui.horizontal(|ui| {
                                            paint_keycap(ui, p, keys);
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        egui::RichText::new(*desc)
                                                            .size(12.0)
                                                            .color(p.text_primary),
                                                    );
                                                },
                                            );
                                        });
                                    }
                                });
                        }
                    }
                }
            });

        if close_now || modal.should_close() {
            self.show_about_modal = false;
        }
    }
}

impl eframe::App for Zen3dApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let now = Instant::now();
        let dt = (now - self.last_frame_time).as_secs_f32().clamp(0.001, 0.1);
        self.last_frame_time = now;

        // 1. 接收单实例 IPC 转发的新打开文件 & 手动更新检查回执
        self.poll_update_check();
        let mut incoming_paths = Vec::new();
        while let Ok(paths) = self.instance_guard.rx.try_recv() {
            incoming_paths.extend(paths);
        }
        if !incoming_paths.is_empty() {
            self.load_paths_into_active(&incoming_paths, false);
        }

        // 2. 接收系统拖放文件
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped.is_empty() {
            self.load_paths_into_active(&dropped, false);
        }

        // 3. 推进相机平滑插值动画（静止时 0 重绘，保证静态 0% CPU/GPU 占用！）
        let mut animating = self.primary.camera.tick_animation(dt);
        if let Some(ref mut sec) = self.secondary {
            animating |= sec.camera.tick_animation(dt);
        }
        if animating {
            ctx.request_repaint();
        }

        // 4. 全局快捷键
        self.handle_shortcuts(&ctx);

        let p = ThemePalette::for_mode(self.settings.dark_theme);
        if !self.zen_mode {
            self.draw_top_bar(ui, &ctx, &p);
            self.draw_bottom_status_bar(ui, &p);
            self.draw_left_assembly_panel(ui, &p);
        }

        // 5. 中央 3D 视口（单视口或左右分屏对比）
        let mut full_vp_rect = Rect::NOTHING;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                full_vp_rect = ui.available_rect_before_wrap();
                if self.split_compare && self.secondary.is_some() {
                    let mid_x = full_vp_rect.center().x;
                    let left_rect = Rect::from_min_max(
                        full_vp_rect.min,
                        Pos2::new(mid_x - 1.0, full_vp_rect.max.y),
                    );
                    let right_rect = Rect::from_min_max(
                        Pos2::new(mid_x + 1.0, full_vp_rect.min.y),
                        full_vp_rect.max,
                    );
                    self.draw_3d_viewport(ui, &p, left_rect, false);
                    self.draw_3d_viewport(ui, &p, right_rect, true);
                    ui.painter().line_segment(
                        [Pos2::new(mid_x, full_vp_rect.min.y), Pos2::new(mid_x, full_vp_rect.max.y)],
                        Stroke::new(2.0, p.border_strong),
                    );
                } else {
                    self.draw_3d_viewport(ui, &p, full_vp_rect, false);
                }
            });

        if full_vp_rect.is_positive() {
            self.draw_floating_inspector_cards(&ctx, full_vp_rect, &p);
        }
        self.draw_context_menu(&ctx, &p);
        self.draw_modals(&ctx, &p);
    }
}

enum TreeAction {
    Select(usize),
    Isolate(usize),
    ToggleVisible(usize),
    ToggleCollapse(usize),
}

#[allow(clippy::too_many_arguments)]
fn render_tree_node(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    doc: &SceneDocument,
    node_id: usize,
    depth: usize,
    filter: &str,
    selected: Option<usize>,
    collapsed: &HashSet<usize>,
    actions: &mut Vec<TreeAction>,
) {
    let Some(node) = doc.nodes.get(node_id) else {
        return;
    };
    if !filter.is_empty() && !subtree_matches(doc, node_id, filter) {
        return;
    }

    let has_children = !node.children.is_empty();
    let is_collapsed = collapsed.contains(&node_id);
    let is_selected = selected == Some(node_id);

    let row_h = 24.0;
    let avail_w = ui.available_width().max(120.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, row_h), Sense::click());

    if is_selected {
        ui.painter().rect_filled(rect, CornerRadius::same(5), p.accent_soft);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(5), p.surface_hover);
    }

    let indent = (depth as f32) * 14.0;
    let x_base = rect.min.x + 4.0 + indent;

    // 折叠/展开小按钮（自绘锐利 + / - 避免缺字）
    let mut toggle_clicked = false;
    if has_children {
        let exp_rect = Rect::from_center_size(Pos2::new(x_base + 6.0, rect.center().y), Vec2::splat(14.0));
        let exp_resp = ui.interact(exp_rect, ui.id().with(("exp", node_id)), Sense::click());
        if exp_resp.clicked() {
            toggle_clicked = true;
            actions.push(TreeAction::ToggleCollapse(node_id));
        }
        let c = exp_rect.center();
        let st = Stroke::new(1.2, p.text_secondary);
        ui.painter().line_segment([Pos2::new(c.x - 3.5, c.y), Pos2::new(c.x + 3.5, c.y)], st);
        if is_collapsed {
            ui.painter().line_segment([Pos2::new(c.x, c.y - 3.5), Pos2::new(c.x, c.y + 3.5)], st);
        }
    }

    // 自绘 14px 显隐微复选框
    let chk_rect = Rect::from_center_size(Pos2::new(x_base + 23.0, rect.center().y), Vec2::splat(15.0));
    let mut vis = node.visible;
    let mut chk_ui = ui.new_child(egui::UiBuilder::new().max_rect(chk_rect));
    let chk_resp = part_check(&mut chk_ui, p, &mut vis);
    if chk_resp.clicked() {
        actions.push(TreeAction::ToggleVisible(node_id));
    }

    // 零件名称（单行防溢）
    let text_x = x_base + 36.0;
    let text_col = if !node.visible {
        p.text_muted
    } else if is_selected {
        p.accent_text
    } else {
        p.text_primary
    };
    let display_name = truncate_by_width(&node.name, (rect.max.x - text_x - 8.0).max(40.0));
    ui.painter().text(
        Pos2::new(text_x, rect.center().y),
        egui::Align2::LEFT_CENTER,
        display_name,
        egui::FontId::proportional(12.0),
        text_col,
    );

    if !toggle_clicked && !chk_resp.clicked() {
        if resp.double_clicked() {
            actions.push(TreeAction::Isolate(node_id));
        } else if resp.clicked() {
            actions.push(TreeAction::Select(node_id));
        }
    }

    if has_children && !is_collapsed {
        for &cid in &node.children {
            render_tree_node(ui, p, doc, cid, depth + 1, filter, selected, collapsed, actions);
        }
    }
}

fn subtree_matches(doc: &SceneDocument, node_id: usize, filter: &str) -> bool {
    let Some(n) = doc.nodes.get(node_id) else {
        return false;
    };
    if n.name.to_ascii_lowercase().contains(filter) {
        return true;
    }
    n.children.iter().any(|&c| subtree_matches(doc, c, filter))
}

fn set_subtree_opacity(doc: &mut SceneDocument, node_id: usize, opacity: f32) {
    let children = if let Some(n) = doc.nodes.get_mut(node_id) {
        n.opacity = opacity;
        n.children.clone()
    } else {
        return;
    };
    for c in children {
        set_subtree_opacity(doc, c, opacity);
    }
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// 按中英文混合视觉像素宽精确截断（ASCII ~6.8px，CJK 全角 ~12.2px），杜绝右侧贴边溢出
fn truncate_by_width(s: &str, max_px: f32) -> String {
    let mut used = 0.0_f32;
    let mut out = String::new();
    let mut truncated = false;
    for ch in s.chars() {
        let w = if ch.is_ascii() { 6.8 } else { 12.2 };
        if used + w + 10.0 > max_px {
            truncated = true;
            break;
        }
        used += w;
        out.push(ch);
    }
    if truncated {
        out.push('…');
    }
    out
}

fn paint_pill(
    ui: &mut egui::Ui,
    fill: Color32,
    border: Option<Color32>,
    fg: Color32,
    text: &str,
) {
    let mut frame = egui::Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(7, 2));
    if let Some(b) = border {
        frame = frame.stroke(Stroke::new(1.0, b));
    }
    frame.show(ui, |ui| {
        ui.label(egui::RichText::new(text).size(11.0).strong().color(fg));
    });
}

fn paint_keycap(ui: &mut egui::Ui, p: &ThemePalette, text: &str) {
    egui::Frame::new()
        .fill(p.surface_elevated)
        .stroke(Stroke::new(1.0, p.border_strong))
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(text)
                    .size(11.0)
                    .monospace()
                    .color(p.text_primary),
            );
        });
}

/// 纯零依赖调用系统默认浏览器打开外链（Windows 原生 ShellExecuteW，无黑框闪烁）
fn open_external_url(url: &str) {
    #[cfg(target_os = "windows")]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;

        #[link(name = "shell32")]
        unsafe extern "system" {
            fn ShellExecuteW(
                hwnd: *mut std::ffi::c_void,
                lp_operation: *const u16,
                lp_file: *const u16,
                lp_parameters: *const u16,
                lp_directory: *const u16,
                n_show_cmd: i32,
            ) -> isize;
        }

        let op: Vec<u16> = OsStr::new("open").encode_wide().chain(Some(0)).collect();
        let target: Vec<u16> = OsStr::new(url).encode_wide().chain(Some(0)).collect();
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1, // SW_SHOWNORMAL
            );
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step_egui_frame(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        right_press: &mut Option<RightPressState>,
        menu: &mut Option<ViewportContextMenu>,
    ) -> Option<Rect> {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
            events,
            ..Default::default()
        };
        let mut menu_rect = None;
        let _ = ctx.run_ui(raw, |ui| {
            let vp_rect = Rect::from_min_size(Pos2::new(200.0, 50.0), Vec2::new(900.0, 700.0));
            let resp = ui.interact(vp_rect, ui.id().with("vp_test"), Sense::click_and_drag());
            let pointer_over = resp.hovered();
            let (btn_r, sec_pressed, sec_released, pointer_pos) = ui.input(|i| {
                (
                    i.pointer.secondary_down(),
                    i.pointer.secondary_pressed(),
                    i.pointer.secondary_released(),
                    i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()),
                )
            });

            if pointer_over && sec_pressed {
                if let Some(pos) = pointer_pos {
                    *right_press = Some(RightPressState {
                        is_secondary: false,
                        origin: pos,
                        max_move_dist: 0.0,
                    });
                }
            }
            if let Some(rp) = right_press {
                if btn_r {
                    if let Some(pos) = pointer_pos {
                        rp.max_move_dist = rp.max_move_dist.max(pos.distance(rp.origin));
                    }
                }
            }
            if sec_released {
                if let Some(rp) = right_press.take() {
                    let pos = pointer_pos.unwrap_or(rp.origin);
                    let final_dist = rp.max_move_dist.max(pos.distance(rp.origin));
                    if final_dist <= RIGHT_CLICK_DEADZONE_PT && vp_rect.contains(pos) {
                        *menu = Some(ViewportContextMenu {
                            screen_pos: pos,
                            is_secondary: false,
                            hit_node: Some(1),
                            hit_info: None,
                            opened_frame: ui.ctx().cumulative_frame_nr(),
                        });
                    }
                }
            }

            if let Some(m) = menu.clone() {
                let area_resp = egui::Area::new(egui::Id::new("test_ctx_menu"))
                    .order(egui::Order::Foreground)
                    .constrain(true)
                    .fade_in(false)
                    .fixed_pos(m.screen_pos)
                    .show(ui.ctx(), |ui| {
                        ui.set_width(196.0);
                        let _ = ui.button("隐藏此零件");
                        let _ = ui.button("孤立显示此零件");
                    })
                    .response;
                menu_rect = Some(area_resp.rect);

                let clicked_outside = if ui.ctx().cumulative_frame_nr() > m.opened_frame {
                    ui.ctx().input(|i| {
                        if !i.pointer.any_pressed() {
                            return false;
                        }
                        match i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()) {
                            Some(pt) => !area_resp.rect.expand(2.0).contains(pt),
                            None => true,
                        }
                    })
                } else {
                    false
                };
                if clicked_outside {
                    *menu = None;
                }
            }
        });
        menu_rect
    }

    #[test]
    fn right_click_menu_never_flashes_and_handles_jitter_and_drag() {
        let ctx = egui::Context::default();
        let mut rp = None;
        let mut menu = None;

        // 1. 悬停进入 3D 视口
        let p1 = Pos2::new(500.0, 400.0);
        step_egui_frame(&ctx, vec![egui::Event::PointerMoved(p1)], &mut rp, &mut menu);
        assert!(menu.is_none());

        // 2. 右键按下 + 轻微手抖 (3, 3)（位移 4.24 <= 6.0）+ 右键抬起
        step_egui_frame(
            &ctx,
            vec![egui::Event::PointerButton {
                pos: p1,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut rp,
            &mut menu,
        );
        let p1_jit = Pos2::new(503.0, 403.0);
        step_egui_frame(&ctx, vec![egui::Event::PointerMoved(p1_jit)], &mut rp, &mut menu);
        step_egui_frame(
            &ctx,
            vec![egui::Event::PointerButton {
                pos: p1_jit,
                button: egui::PointerButton::Secondary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut rp,
            &mut menu,
        );
        // 关键断言：抬起当帧菜单必须稳稳存在，不可同帧闪退！
        assert!(menu.is_some(), "右键抬起当帧菜单不应被外部点击误关");

        // 3. 连续 3 个空闲帧菜单必须保持显示
        let mut last_rect = None;
        for _ in 0..3 {
            last_rect = step_egui_frame(&ctx, vec![], &mut rp, &mut menu);
            assert!(menu.is_some(), "菜单在空闲帧中必须持续保持可见");
        }
        let mrect = last_rect.expect("菜单矩形应有效");

        // 4. 在菜单内部按下左键，菜单不可提前关闭（允许正常点击按钮）
        let inside = mrect.center();
        step_egui_frame(&ctx, vec![egui::Event::PointerMoved(inside)], &mut rp, &mut menu);
        step_egui_frame(
            &ctx,
            vec![egui::Event::PointerButton {
                pos: inside,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut rp,
            &mut menu,
        );
        assert!(menu.is_some(), "点击菜单内部时不可提前关闭");
        step_egui_frame(
            &ctx,
            vec![egui::Event::PointerButton {
                pos: inside,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut rp,
            &mut menu,
        );

        // 5. 在菜单外部另一个位置再次右键短按：旧菜单先关，抬起后立刻在新位置弹出
        let p2 = Pos2::new(820.0, 560.0);
        step_egui_frame(&ctx, vec![egui::Event::PointerMoved(p2)], &mut rp, &mut menu);
        step_egui_frame(
            &ctx,
            vec![egui::Event::PointerButton {
                pos: p2,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut rp,
            &mut menu,
        );
        assert!(menu.is_none(), "在外部按下新按键时旧菜单应立即关闭");
        step_egui_frame(
            &ctx,
            vec![egui::Event::PointerButton {
                pos: p2,
                button: egui::PointerButton::Secondary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut rp,
            &mut menu,
        );
        assert!(
            menu.as_ref().is_some_and(|m| m.screen_pos.distance(p2) < 1.0),
            "在另一处右键抬起应在新位置稳定弹出菜单"
        );

        // 6. 在外部左键点击关闭菜单
        let p3 = Pos2::new(300.0, 200.0);
        step_egui_frame(&ctx, vec![egui::Event::PointerMoved(p3)], &mut rp, &mut menu);
        step_egui_frame(
            &ctx,
            vec![egui::Event::PointerButton {
                pos: p3,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut rp,
            &mut menu,
        );
        assert!(menu.is_none(), "在外部左键按下后菜单应立即关闭");

        // 7. 右键大幅拖拽旋转（位移 40pt > 6pt）抬起时绝不误弹菜单
        step_egui_frame(
            &ctx,
            vec![egui::Event::PointerButton {
                pos: p3,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut rp,
            &mut menu,
        );
        let p3_drag = Pos2::new(340.0, 210.0);
        step_egui_frame(&ctx, vec![egui::Event::PointerMoved(p3_drag)], &mut rp, &mut menu);
        step_egui_frame(
            &ctx,
            vec![egui::Event::PointerButton {
                pos: p3_drag,
                button: egui::PointerButton::Secondary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut rp,
            &mut menu,
        );
        assert!(menu.is_none(), "右键拖拽旋转后抬起不应误弹右键菜单");
    }
}
