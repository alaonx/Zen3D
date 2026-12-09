use glam::DVec3;

use crate::bvh::{PickHit, SnapKind};
use crate::scene::{AnalyticSurface, EdgeKind, SceneDocument};

/// 单元素速览测量结果（点选即读）
#[derive(Debug, Clone)]
pub struct SingleElementInfo {
    pub part_name: String,
    pub surface_label: String,
    pub face_area_mm2: Option<f64>,
    /// 若为圆柱/圆孔/球面，直出精确直径与半径
    pub diameter_mm: Option<f64>,
    pub radius_mm: Option<f64>,
    /// 若靠近特征边，直出边长
    pub edge_length_mm: Option<f64>,
    pub snap_kind: SnapKind,
    pub point_mm: [f64; 3],
}

/// 双元素/两点精确测量结果
#[derive(Debug, Clone)]
pub struct PairMeasurement {
    pub p1: [f64; 3],
    pub p2: [f64; 3],
    /// 两捕捉点间直线欧氏距离
    pub point_distance_mm: f64,
    pub delta_xyz_mm: [f64; 3],
    /// 特殊 CAD 几何关系（如平行面垂直间距、两孔圆心距、两面夹角）
    pub relation_label: Option<String>,
    pub relation_value: Option<String>,
    /// 两平面夹角（度）
    pub angle_deg: Option<f64>,
}

/// 根据单次射线命中计算该面/边的工程速览信息
pub fn inspect_single_hit(
    doc: &SceneDocument,
    hit: &PickHit,
    explode_factor: f32,
) -> Option<SingleElementInfo> {
    let part = doc.parts.get(hit.part_index)?;
    let world_m = doc.effective_node_transform(hit.node_id, explode_factor);

    let mut surface_label = "自由曲面".to_string();
    let mut face_area_mm2 = None;
    let mut diameter_mm = None;
    let mut radius_mm = None;

    if let Some(fidx) = hit.face_index {
        if let Some(face) = part.faces.get(fidx) {
            let ws = face.surface.transformed(world_m);
            surface_label = ws.kind_label().to_string();
            if face.area > 0.0 {
                face_area_mm2 = Some(face.area);
            }
            match ws {
                AnalyticSurface::Cylinder { radius, .. } | AnalyticSurface::Sphere { radius, .. } => {
                    radius_mm = Some(radius);
                    diameter_mm = Some(radius * 2.0);
                }
                AnalyticSurface::Torus {
                    major_radius,
                    minor_radius,
                    ..
                } => {
                    radius_mm = Some(minor_radius);
                    diameter_mm = Some(major_radius * 2.0);
                }
                _ => {}
            }
        }
    }

    let mut edge_length_mm = None;
    if let Some(eidx) = hit.edge_index {
        if let Some(edge) = part.edges.get(eidx) {
            edge_length_mm = Some(edge.length);
            if radius_mm.is_none() {
                if let EdgeKind::Circle { radius, .. } = edge.kind {
                    radius_mm = Some(radius);
                    diameter_mm = Some(radius * 2.0);
                }
            }
        }
    }

    Some(SingleElementInfo {
        part_name: part.name.clone(),
        surface_label,
        face_area_mm2,
        diameter_mm,
        radius_mm,
        edge_length_mm,
        snap_kind: hit.snap_kind,
        point_mm: [
            hit.snapped_point.x as f64,
            hit.snapped_point.y as f64,
            hit.snapped_point.z as f64,
        ],
    })
}

/// 根据两次命中计算精确工程测量（直线距离 + ΔX/ΔY/ΔZ + 平行面间距 / 两孔圆心距 / 两面夹角）
pub fn measure_pair_hits(
    doc: &SceneDocument,
    a: &PickHit,
    b: &PickHit,
    explode_factor: f32,
) -> PairMeasurement {
    let p1 = DVec3::new(
        a.snapped_point.x as f64,
        a.snapped_point.y as f64,
        a.snapped_point.z as f64,
    );
    let p2 = DVec3::new(
        b.snapped_point.x as f64,
        b.snapped_point.y as f64,
        b.snapped_point.z as f64,
    );
    let diff = p2 - p1;

    let surf_a = a.face_index.and_then(|fi| {
        let part = doc.parts.get(a.part_index)?;
        let wm = doc.effective_node_transform(a.node_id, explode_factor);
        Some(part.faces.get(fi)?.surface.transformed(wm))
    });
    let surf_b = b.face_index.and_then(|fi| {
        let part = doc.parts.get(b.part_index)?;
        let wm = doc.effective_node_transform(b.node_id, explode_factor);
        Some(part.faces.get(fi)?.surface.transformed(wm))
    });

    let mut relation_label = None;
    let mut relation_value = None;
    let mut angle_deg = None;

    match (surf_a, surf_b) {
        (
            Some(AnalyticSurface::Plane {
                origin: oa,
                normal: na,
            }),
            Some(AnalyticSurface::Plane {
                origin: ob,
                normal: nb,
            }),
        ) => {
            let n1 = DVec3::from_array(na).normalize_or_zero();
            let n2 = DVec3::from_array(nb).normalize_or_zero();
            let cos_a = n1.dot(n2).clamp(-1.0, 1.0);
            let deg = cos_a.abs().acos().to_degrees();
            if deg < 0.25 {
                // 平行平面：精确垂直距离
                let perp = (DVec3::from_array(ob) - DVec3::from_array(oa))
                    .dot(n1)
                    .abs();
                relation_label = Some("平行面垂直间距".to_string());
                relation_value = Some(format!("{perp:.3} mm"));
            } else {
                angle_deg = Some(deg);
                relation_label = Some("两平面夹角".to_string());
                relation_value = Some(format!("{deg:.2}°"));
            }
        }
        (
            Some(AnalyticSurface::Cylinder {
                origin: oa,
                axis: aa,
                radius: ra,
            }),
            Some(AnalyticSurface::Cylinder {
                origin: ob,
                axis: ab,
                radius: rb,
            }),
        ) => {
            let d1 = DVec3::from_array(aa).normalize_or_zero();
            let d2 = DVec3::from_array(ab).normalize_or_zero();
            let parallel = d1.dot(d2).abs() > 0.9995;
            if parallel {
                // 平行圆柱孔：精确轴心距（两孔中心距！）
                let delta = DVec3::from_array(ob) - DVec3::from_array(oa);
                let axial = d1 * delta.dot(d1);
                let c2c = (delta - axial).length();
                relation_label = Some("两孔中心距".to_string());
                relation_value = Some(format!("{c2c:.3} mm (Ø{:.2} / Ø{:.2})", ra * 2.0, rb * 2.0));
            } else {
                let deg = d1.dot(d2).abs().clamp(0.0, 1.0).acos().to_degrees();
                angle_deg = Some(deg);
                relation_label = Some("两轴线夹角".to_string());
                relation_value = Some(format!("{deg:.2}°"));
            }
        }
        (
            Some(AnalyticSurface::Cylinder {
                origin: oc,
                axis: ac,
                ..
            }),
            Some(AnalyticSurface::Plane {
                origin: op,
                normal: np,
            }),
        )
        | (
            Some(AnalyticSurface::Plane {
                origin: op,
                normal: np,
            }),
            Some(AnalyticSurface::Cylinder {
                origin: oc,
                axis: ac,
                ..
            }),
        ) => {
            let axis = DVec3::from_array(ac).normalize_or_zero();
            let normal = DVec3::from_array(np).normalize_or_zero();
            if axis.dot(normal).abs() < 0.01 {
                // 圆柱轴线平行于平面：计算孔中心到平面的垂直距离
                let dist = (DVec3::from_array(oc) - DVec3::from_array(op))
                    .dot(normal)
                    .abs();
                relation_label = Some("孔心到平面间距".to_string());
                relation_value = Some(format!("{dist:.3} mm"));
            }
        }
        _ => {}
    }

    PairMeasurement {
        p1: [p1.x, p1.y, p1.z],
        p2: [p2.x, p2.y, p2.z],
        point_distance_mm: diff.length(),
        delta_xyz_mm: [diff.x.abs(), diff.y.abs(), diff.z.abs()],
        relation_label,
        relation_value,
        angle_deg,
    }
}
