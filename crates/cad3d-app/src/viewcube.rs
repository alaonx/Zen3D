use cad3d_render::{OrbitCamera, ViewPreset};
use eframe::egui::{self, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2};
use glam::{Vec3, Vec4};

use crate::theme::ThemePalette;

/// 在视口右上角绘制交互式 3D 视图立方体（ViewCube）：
/// - 实时跟随 OrbitCamera 旋转；
/// - 点击任意面平滑过渡到对应标准视图（前/后/左/右/顶/底）；
/// - 按住立方体拖拽直接旋转主视口；
/// - 右下角附带一颗极简等轴测「ISO」复位圆纽。
pub fn draw_viewcube(
    ui: &mut egui::Ui,
    viewport_rect: Rect,
    slot_id: u64,
    camera: &mut OrbitCamera,
    p: &ThemePalette,
) -> Option<ViewPreset> {
    let cube_box = Rect::from_min_size(
        Pos2::new(viewport_rect.max.x - 104.0, viewport_rect.min.y + 12.0),
        Vec2::new(92.0, 92.0),
    );
    let resp = ui.interact(
        cube_box,
        ui.id().with(("zen3d_viewcube", slot_id)),
        Sense::click_and_drag(),
    );

    if resp.dragged() {
        let d = resp.drag_delta();
        camera.orbit(glam::Vec2::new(d.x, d.y));
    }

    let painter = ui.painter_at(viewport_rect);
    let center = cube_box.center();
    let radius = 31.0_f32;

    // 淡柔底圆背板
    painter.circle_filled(
        center,
        43.0,
        if p.dark {
            Color32::from_rgba_unmultiplied(18, 22, 30, 175)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 195)
        },
    );
    painter.circle_stroke(
        center,
        43.0,
        Stroke::new(1.0, p.border_strong.gamma_multiply(0.7)),
    );

    // 仅取相机旋转基向量（不含平移）
    let right = camera.right();
    let up = camera.up();
    let forward = camera.forward();
    let project = |v: Vec3| -> (Pos2, f32) {
        let sx = v.dot(right);
        let sy = v.dot(up);
        let sz = v.dot(forward); // 越小离相机越近
        (Pos2::new(center.x + sx * radius, center.y - sy * radius), sz)
    };

    struct CubeFace {
        preset: ViewPreset,
        label: &'static str,
        normal: Vec3,
        corners: [Vec3; 4],
    }

    let faces = [
        CubeFace {
            preset: ViewPreset::Top,
            label: "顶",
            normal: Vec3::Z,
            corners: [
                Vec3::new(-1.0, -1.0, 1.0),
                Vec3::new(1.0, -1.0, 1.0),
                Vec3::new(1.0, 1.0, 1.0),
                Vec3::new(-1.0, 1.0, 1.0),
            ],
        },
        CubeFace {
            preset: ViewPreset::Bottom,
            label: "底",
            normal: Vec3::NEG_Z,
            corners: [
                Vec3::new(-1.0, 1.0, -1.0),
                Vec3::new(1.0, 1.0, -1.0),
                Vec3::new(1.0, -1.0, -1.0),
                Vec3::new(-1.0, -1.0, -1.0),
            ],
        },
        CubeFace {
            preset: ViewPreset::Front,
            label: "前",
            normal: Vec3::NEG_Y,
            corners: [
                Vec3::new(-1.0, -1.0, -1.0),
                Vec3::new(1.0, -1.0, -1.0),
                Vec3::new(1.0, -1.0, 1.0),
                Vec3::new(-1.0, -1.0, 1.0),
            ],
        },
        CubeFace {
            preset: ViewPreset::Back,
            label: "后",
            normal: Vec3::Y,
            corners: [
                Vec3::new(1.0, 1.0, -1.0),
                Vec3::new(-1.0, 1.0, -1.0),
                Vec3::new(-1.0, 1.0, 1.0),
                Vec3::new(1.0, 1.0, 1.0),
            ],
        },
        CubeFace {
            preset: ViewPreset::Right,
            label: "右",
            normal: Vec3::X,
            corners: [
                Vec3::new(1.0, -1.0, -1.0),
                Vec3::new(1.0, 1.0, -1.0),
                Vec3::new(1.0, 1.0, 1.0),
                Vec3::new(1.0, -1.0, 1.0),
            ],
        },
        CubeFace {
            preset: ViewPreset::Left,
            label: "左",
            normal: Vec3::NEG_X,
            corners: [
                Vec3::new(-1.0, 1.0, -1.0),
                Vec3::new(-1.0, -1.0, -1.0),
                Vec3::new(-1.0, -1.0, 1.0),
                Vec3::new(-1.0, 1.0, 1.0),
            ],
        },
    ];

    // 仅渲染朝向相机的面（dot(normal, forward) < 0），并按深度从远到近排序
    let mut visible: Vec<(f32, &CubeFace, Vec<Pos2>, Pos2)> = Vec::new();
    for f in &faces {
        let facing = f.normal.dot(forward);
        if facing >= -0.02 {
            continue;
        }
        let mut pts = Vec::with_capacity(4);
        let mut depth_sum = 0.0;
        let mut c2 = Vec2::ZERO;
        for &v in &f.corners {
            let (pt, d) = project(v * 0.66);
            pts.push(pt);
            depth_sum += d;
            c2 += pt.to_vec2();
        }
        visible.push((depth_sum * 0.25, f, pts, (c2 * 0.25).to_pos2()));
    }
    visible.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    let hover_pos = resp.hover_pos();
    let mut hovered_preset = None;
    for (_, f, pts, _) in visible.iter().rev() {
        if let Some(hp) = hover_pos {
            if point_in_quad(hp, pts) {
                hovered_preset = Some(f.preset);
                break;
            }
        }
    }

    for (_, f, pts, fc) in &visible {
        let is_hov = hovered_preset == Some(f.preset);
        let shade = ((-f.normal.dot(forward)).clamp(0.2, 1.0) * 0.28 + 0.72) as f32;
        let fill = if is_hov {
            p.accent_soft
        } else if p.dark {
            let v = (42.0 * shade) as u8;
            Color32::from_rgb(v, v + 6, v + 16)
        } else {
            let v = (248.0 * shade) as u8;
            Color32::from_rgb(v.saturating_sub(4), v, v.saturating_add(4))
        };
        let stroke = Stroke::new(
            1.1,
            if is_hov { p.accent } else { p.border_strong },
        );
        painter.add(egui::Shape::convex_polygon(pts.clone(), fill, stroke));
        painter.text(
            *fc,
            egui::Align2::CENTER_CENTER,
            f.label,
            FontId::proportional(11.5),
            if is_hov { p.accent_text } else { p.text_primary },
        );
    }

    // 在左下角绘制极简 XYZ 世界坐标轴指示器
    let axis_origin = Pos2::new(viewport_rect.min.x + 36.0, viewport_rect.max.y - 36.0);
    let axis_len = 22.0;
    let axes = [
        (Vec3::X, "X", Color32::from_rgb(239, 68, 68)),
        (Vec3::Y, "Y", Color32::from_rgb(34, 197, 94)),
        (Vec3::Z, "Z", Color32::from_rgb(59, 130, 246)),
    ];
    for (dir, name, col) in axes {
        let tip = Pos2::new(
            axis_origin.x + dir.dot(right) * axis_len,
            axis_origin.y - dir.dot(up) * axis_len,
        );
        painter.line_segment([axis_origin, tip], Stroke::new(1.8, col));
        let lbl = Pos2::new(
            axis_origin.x + dir.dot(right) * (axis_len + 9.0),
            axis_origin.y - dir.dot(up) * (axis_len + 9.0),
        );
        painter.text(lbl, egui::Align2::CENTER_CENTER, name, FontId::monospace(10.0), col);
    }

    // 底部等轴测微按钮
    let iso_rect = Rect::from_center_size(
        Pos2::new(cube_box.max.x - 14.0, cube_box.max.y + 4.0),
        Vec2::new(30.0, 18.0),
    );
    let iso_resp = ui.interact(
        iso_rect,
        ui.id().with(("zen3d_viewcube_iso", slot_id)),
        Sense::click(),
    );
    painter.rect_filled(
        iso_rect,
        egui::CornerRadius::same(5),
        if iso_resp.hovered() { p.accent_soft } else { p.surface_elevated },
    );
    painter.rect_stroke(
        iso_rect,
        egui::CornerRadius::same(5),
        Stroke::new(1.0, if iso_resp.hovered() { p.accent } else { p.border_strong }),
        egui::StrokeKind::Inside,
    );
    painter.text(
        iso_rect.center(),
        egui::Align2::CENTER_CENTER,
        "ISO",
        FontId::monospace(9.5),
        if iso_resp.hovered() { p.accent_text } else { p.text_secondary },
    );

    if iso_resp.clicked() {
        return Some(ViewPreset::Iso);
    }
    if resp.clicked() {
        return hovered_preset;
    }
    None
}

fn point_in_quad(pt: Pos2, quad: &[Pos2]) -> bool {
    if quad.len() != 4 {
        return false;
    }
    let mut pos = 0;
    let mut neg = 0;
    for i in 0..4 {
        let a = quad[i];
        let b = quad[(i + 1) % 4];
        let cross = (b.x - a.x) * (pt.y - a.y) - (b.y - a.y) * (pt.x - a.x);
        if cross >= 0.0 { pos += 1; } else { neg += 1; }
    }
    pos == 4 || neg == 4
}

#[allow(dead_code)]
fn _unused_vec4() {
    let _ = Vec4::ZERO;
}
