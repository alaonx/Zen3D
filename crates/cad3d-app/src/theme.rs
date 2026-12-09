use eframe::egui::{
    self, Color32, CornerRadius, FontId, Margin, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
};

/// Zen3D 现代极简视觉色板（与 ZenCAD 一脉相承的 Studio Light / Cad Dark 高定双主题）
#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub dark: bool,
    pub surface_bar: Color32,
    pub surface_panel: Color32,
    pub surface_elevated: Color32,
    pub surface_subtle: Color32,
    pub surface_hover: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub accent_border: Color32,
    pub accent_text: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub success: Color32,
    pub danger: Color32,
}

impl ThemePalette {
    pub fn for_mode(dark: bool) -> Self {
        if dark { Self::dark() } else { Self::light() }
    }

    pub fn light() -> Self {
        Self {
            dark: false,
            surface_bar: Color32::from_rgb(255, 255, 255),
            surface_panel: Color32::from_rgb(248, 250, 252),
            surface_elevated: Color32::from_rgb(255, 255, 255),
            surface_subtle: Color32::from_rgb(239, 243, 248),
            surface_hover: Color32::from_rgb(228, 234, 242),
            border: Color32::from_rgb(226, 232, 240),
            border_strong: Color32::from_rgb(203, 213, 225),
            accent: Color32::from_rgb(37, 99, 235),
            accent_soft: Color32::from_rgb(224, 238, 255),
            accent_border: Color32::from_rgb(147, 197, 253),
            accent_text: Color32::from_rgb(29, 78, 216),
            text_primary: Color32::from_rgb(15, 23, 42),
            text_secondary: Color32::from_rgb(71, 85, 105),
            text_muted: Color32::from_rgb(148, 163, 184),
            success: Color32::from_rgb(16, 185, 129),
            danger: Color32::from_rgb(220, 38, 38),
        }
    }

    pub fn dark() -> Self {
        Self {
            dark: true,
            surface_bar: Color32::from_rgb(22, 26, 34),
            surface_panel: Color32::from_rgb(25, 29, 38),
            surface_elevated: Color32::from_rgb(31, 36, 48),
            surface_subtle: Color32::from_rgb(16, 19, 26),
            surface_hover: Color32::from_rgb(40, 47, 62),
            border: Color32::from_rgb(38, 45, 60),
            border_strong: Color32::from_rgb(56, 65, 86),
            accent: Color32::from_rgb(59, 130, 246),
            accent_soft: Color32::from_rgba_unmultiplied(59, 130, 246, 44),
            accent_border: Color32::from_rgba_unmultiplied(96, 165, 250, 125),
            accent_text: Color32::from_rgb(147, 197, 253),
            text_primary: Color32::from_rgb(241, 245, 249),
            text_secondary: Color32::from_rgb(148, 163, 184),
            text_muted: Color32::from_rgb(100, 116, 139),
            success: Color32::from_rgb(52, 211, 153),
            danger: Color32::from_rgb(248, 113, 113),
        }
    }
}

pub fn apply_zen3d_theme(ctx: &egui::Context, dark: bool) {
    let p = ThemePalette::for_mode(dark);
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    visuals.panel_fill = p.surface_panel;
    visuals.window_fill = p.surface_elevated;
    visuals.faint_bg_color = p.surface_subtle;
    visuals.extreme_bg_color = if dark {
        Color32::from_rgb(13, 16, 22)
    } else {
        Color32::from_rgb(255, 255, 255)
    };
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.window_stroke = Stroke::new(1.0, p.border_strong);
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, if dark { 115 } else { 28 }),
    };
    visuals.window_shadow = visuals.popup_shadow;

    visuals.selection.bg_fill = p.accent_soft;
    visuals.selection.stroke = Stroke::new(1.0, p.accent);

    let r6 = CornerRadius::same(6);
    visuals.widgets.noninteractive.bg_fill = p.surface_panel;
    visuals.widgets.noninteractive.weak_bg_fill = p.surface_subtle;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.noninteractive.corner_radius = r6;

    visuals.widgets.inactive.bg_fill = if dark {
        Color32::from_rgb(33, 39, 52)
    } else {
        Color32::from_rgb(241, 245, 249)
    };
    visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.15, p.border_strong);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.inactive.corner_radius = r6;

    visuals.widgets.hovered.bg_fill = p.surface_hover;
    visuals.widgets.hovered.weak_bg_fill = p.surface_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.border_strong);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.hovered.corner_radius = r6;
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = p.accent_soft;
    visuals.widgets.active.weak_bg_fill = p.accent_soft;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, p.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, p.accent_text);
    visuals.widgets.active.corner_radius = r6;
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = p.surface_hover;
    visuals.widgets.open.weak_bg_fill = p.surface_hover;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, p.accent_border);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.open.corner_radius = r6;

    let egui_theme = if dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    ctx.set_theme(egui_theme);
    ctx.style_mut_of(egui_theme, |s| {
        s.visuals = visuals;
        s.spacing.item_spacing = Vec2::new(6.0, 5.0);
        s.spacing.button_padding = Vec2::new(9.0, 4.5);
        s.spacing.interact_size.y = 26.0;
        s.spacing.scroll.bar_width = 7.0;
        s.spacing.scroll.floating = true;
        s.visuals.button_frame = true;
    });
}

/// 自绘 Zen3D 极简等轴测几何立方体微标（无缺字、矢量锐利）
pub fn paint_brand_mark(ui: &mut egui::Ui, p: &ThemePalette, size: f32) -> Rect {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let painter = ui.painter();
    let c = rect.center();
    let r = size * 0.44;
    let dx = r * 0.866;
    let dy = r * 0.50;

    let top = Pos2::new(c.x, c.y - r);
    let tr = Pos2::new(c.x + dx, c.y - dy);
    let br = Pos2::new(c.x + dx, c.y + dy);
    let bot = Pos2::new(c.x, c.y + r);
    let bl = Pos2::new(c.x - dx, c.y + dy);
    let tl = Pos2::new(c.x - dx, c.y - dy);

    // 三面层次填充
    let top_col = Color32::from_rgb(96, 165, 250);
    let left_col = p.accent;
    let right_col = if p.dark {
        Color32::from_rgb(30, 64, 175)
    } else {
        Color32::from_rgb(29, 78, 216)
    };

    painter.add(egui::Shape::convex_polygon(
        vec![top, tr, c, tl],
        top_col,
        Stroke::NONE,
    ));
    painter.add(egui::Shape::convex_polygon(
        vec![tl, c, bot, bl],
        left_col,
        Stroke::NONE,
    ));
    painter.add(egui::Shape::convex_polygon(
        vec![c, tr, br, bot],
        right_col,
        Stroke::NONE,
    ));
    let edge = Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 160));
    painter.line_segment([tl, c], edge);
    painter.line_segment([tr, c], edge);
    painter.line_segment([c, bot], edge);
    rect
}

pub fn toolbar_btn(ui: &mut egui::Ui, p: &ThemePalette, text: &str, enabled: bool) -> egui::Response {
    let btn = egui::Button::new(
        egui::RichText::new(text)
            .size(12.5)
            .color(if enabled { p.text_primary } else { p.text_muted }),
    )
    .fill(Color32::TRANSPARENT)
    .stroke(Stroke::NONE)
    .corner_radius(CornerRadius::same(6))
    .min_size(Vec2::new(0.0, 26.0));
    ui.add_enabled(enabled, btn)
}

pub fn toolbar_toggle(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    active: bool,
    text: &str,
) -> egui::Response {
    let (fill, stroke, fg) = if active {
        (p.accent_soft, Stroke::new(1.0, p.accent_border), p.accent_text)
    } else {
        (Color32::TRANSPARENT, Stroke::NONE, p.text_secondary)
    };
    let btn = egui::Button::new(egui::RichText::new(text).size(12.5).color(fg))
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(6))
        .min_size(Vec2::new(0.0, 26.0));
    ui.add(btn)
}

pub fn segment_tab(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    active: bool,
    text: &str,
) -> egui::Response {
    let (fill, stroke, fg) = if active {
        (
            p.surface_elevated,
            Stroke::new(1.0, if p.dark { p.accent_border } else { p.border_strong }),
            p.accent_text,
        )
    } else {
        (Color32::TRANSPARENT, Stroke::NONE, p.text_secondary)
    };
    let btn = egui::Button::new(egui::RichText::new(text).size(12.0).color(fg))
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(5))
        .min_size(Vec2::new(0.0, 23.0));
    ui.add(btn)
}

pub fn subtle_vsep(ui: &mut egui::Ui, p: &ThemePalette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(8.0, 18.0), Sense::hover());
    let x = rect.center().x;
    ui.painter().line_segment(
        [Pos2::new(x, rect.min.y + 1.0), Pos2::new(x, rect.max.y - 1.0)],
        Stroke::new(1.0, p.border),
    );
}

pub fn section_header(ui: &mut egui::Ui, p: &ThemePalette, title: &str, badge: Option<&str>) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(title)
                .size(12.0)
                .strong()
                .color(p.text_secondary),
        );
        if let Some(b) = badge {
            egui::Frame::new()
                .fill(p.surface_subtle)
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(6, 1))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(b)
                            .size(10.5)
                            .color(p.text_secondary),
                    );
                });
        }
    });
}

/// 自绘 14×14 圆角矢量微复选框（用于装配树零件显隐）
pub fn part_check(ui: &mut egui::Ui, p: &ThemePalette, checked: &mut bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(14.5), Sense::click());
    if resp.clicked() {
        *checked = !*checked;
    }
    let painter = ui.painter();
    let box_rect = rect.shrink(0.5);
    if *checked {
        painter.rect_filled(box_rect, CornerRadius::same(4), p.accent);
        let c = box_rect.center();
        let tick = Stroke::new(1.5, Color32::WHITE);
        painter.line_segment([Pos2::new(c.x - 3.2, c.y + 0.1), Pos2::new(c.x - 0.8, c.y + 2.6)], tick);
        painter.line_segment([Pos2::new(c.x - 0.8, c.y + 2.6), Pos2::new(c.x + 3.4, c.y - 2.5)], tick);
    } else {
        let fill = if resp.hovered() {
            p.surface_hover
        } else {
            Color32::TRANSPARENT
        };
        painter.rect_filled(box_rect, CornerRadius::same(4), fill);
        painter.rect_stroke(
            box_rect,
            CornerRadius::same(4),
            Stroke::new(1.1, p.border_strong),
            StrokeKind::Inside,
        );
    }
    resp
}

/// 精致悬浮卡片外框
pub fn floating_card_frame(p: &ThemePalette) -> egui::Frame {
    egui::Frame::new()
        .fill(if p.dark {
            Color32::from_rgba_unmultiplied(24, 29, 39, 238)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 242)
        })
        .stroke(Stroke::new(1.0, p.border_strong))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(10))
        .shadow(egui::epaint::Shadow {
            offset: [0, 4],
            blur: 14,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, if p.dark { 96 } else { 22 }),
        })
}

pub fn kv_row(ui: &mut egui::Ui, p: &ThemePalette, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(label).size(11.5).color(p.text_secondary));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                egui::RichText::new(value)
                    .size(11.5)
                    .strong()
                    .color(p.text_primary),
            );
        });
    });
}

/// 精致极简小图标按钮（固定 20×20，用于弹窗右上角关闭等操作）
pub fn mini_icon_btn(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    glyph: &str,
    danger_hover: bool,
    tooltip: &str,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
    let hovered = resp.hovered();
    if hovered {
        let bg = if danger_hover {
            Color32::from_rgba_unmultiplied(239, 68, 68, if p.dark { 52 } else { 32 })
        } else {
            p.surface_hover
        };
        ui.painter().rect_filled(rect, CornerRadius::same(4), bg);
    }
    let fg = if hovered && danger_hover {
        p.danger
    } else if hovered {
        p.text_primary
    } else {
        p.text_muted
    };
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(12.5),
        fg,
    );
    resp.on_hover_text(tooltip)
}

#[allow(dead_code)]
fn _keep_font_id() {
    let _ = FontId::default();
}
