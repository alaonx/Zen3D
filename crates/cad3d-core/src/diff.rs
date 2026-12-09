use glam::{Mat4, Vec3};
use rayon::prelude::*;

use crate::bvh::ScenePicker;
use crate::geometry::finalize_part_mesh;
use crate::scene::{
    Aabb, AssemblyNode, DisplayCorrection, MassProperties, ParseBackend, PartMesh, SceneDocument,
};

/// 3D 叠合比对对齐模式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffAlignMode {
    /// 原始世界坐标直接对齐（适合同装配基准导出的新旧改版件）
    WorldOrigin,
    /// 包围盒中心自动对齐（适合导出原点发生偏移的两个模型）
    BoundingCenter,
}

impl DiffAlignMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::WorldOrigin => "原始世界坐标对齐",
            Self::BoundingCenter => "包围盒中心自动对齐",
        }
    }
}

/// 3D 叠合差异统计结果
#[derive(Debug, Clone)]
pub struct DiffStats {
    pub unchanged_tris: usize,
    pub added_tris: usize,
    pub removed_tris: usize,
    pub max_deviation_mm: f32,
    pub tolerance_mm: f32,
}

impl DiffStats {
    pub fn changed_ratio_percent(&self) -> f32 {
        let total = (self.unchanged_tris + self.added_tris + self.removed_tris).max(1);
        ((self.added_tris + self.removed_tris) as f32 / total as f32) * 100.0
    }
}

const COLOR_UNCHANGED: [f32; 4] = [0.68, 0.72, 0.78, 1.0];
const COLOR_ADDED: [f32; 4] = [0.16, 0.84, 0.45, 1.0];
const COLOR_REMOVED: [f32; 4] = [0.95, 0.28, 0.28, 1.0];

struct WorldTri {
    p: [Vec3; 3],
    n: [Vec3; 3],
}

fn collect_world_triangles(doc: &SceneDocument, offset: Vec3) -> Vec<WorldTri> {
    let mut tris = Vec::new();
    for node in &doc.nodes {
        let Some(pidx) = node.part_index else {
            continue;
        };
        if !doc.is_node_effectively_visible(node.id) {
            continue;
        }
        let Some(part) = doc.parts.get(pidx) else {
            continue;
        };
        let wm = Mat4::from_translation(offset) * node.world_transform;
        for tri in part.indices.chunks_exact(3) {
            let i0 = tri[0] as usize;
            let i1 = tri[1] as usize;
            let i2 = tri[2] as usize;
            if i0 >= part.positions.len() || i1 >= part.positions.len() || i2 >= part.positions.len() {
                continue;
            }
            let p0 = wm.transform_point3(Vec3::from_array(part.positions[i0]));
            let p1 = wm.transform_point3(Vec3::from_array(part.positions[i1]));
            let p2 = wm.transform_point3(Vec3::from_array(part.positions[i2]));
            let n0 = wm
                .transform_vector3(Vec3::from_array(
                    part.normals.get(i0).copied().unwrap_or([0.0, 0.0, 1.0]),
                ))
                .normalize_or_zero();
            let n1 = wm
                .transform_vector3(Vec3::from_array(
                    part.normals.get(i1).copied().unwrap_or([0.0, 0.0, 1.0]),
                ))
                .normalize_or_zero();
            let n2 = wm
                .transform_vector3(Vec3::from_array(
                    part.normals.get(i2).copied().unwrap_or([0.0, 0.0, 1.0]),
                ))
                .normalize_or_zero();
            tris.push(WorldTri {
                p: [p0, p1, p2],
                n: [n0, n1, n2],
            });
        }
    }
    tris
}

fn build_diff_part(name: &str, tris: &[&WorldTri], color: [f32; 4]) -> Option<PartMesh> {
    if tris.is_empty() {
        return None;
    }
    let mut positions = Vec::with_capacity(tris.len() * 3);
    let mut normals = Vec::with_capacity(tris.len() * 3);
    let mut indices = Vec::with_capacity(tris.len() * 3);
    for t in tris {
        let base = positions.len() as u32;
        for k in 0..3 {
            positions.push(t.p[k].to_array());
            normals.push(t.n[k].to_array());
        }
        indices.push(base);
        indices.push(base + 1);
        indices.push(base + 2);
    }
    let mut part = PartMesh {
        name: name.to_string(),
        positions,
        normals,
        colors: Vec::new(),
        indices,
        faces: Vec::new(),
        edges: Vec::new(),
        default_color: color,
        mass: MassProperties::default(),
    };
    finalize_part_mesh(&mut part, 28.0);
    Some(part)
}

/// 精确 3D 叠合找不同引擎：
/// - 将旧版 (base) 与新版 (target) 对齐到统一坐标系；
/// - 基于 BVH 最近点距离多线程并行分类：未变更 (灰) / 新版新增凸起 (绿) / 旧版删除削减 (红)；
/// - 生成 3 节点独立只读 SceneDocument，原生支持装配树单看新增/删除、剖切、测量与透明截图。
pub fn compute_3d_diff(
    base: &SceneDocument,
    target: &SceneDocument,
    align: DiffAlignMode,
    tolerance_mm: f32,
) -> (SceneDocument, DiffStats) {
    let tol = tolerance_mm.max(0.01);
    let target_offset = match align {
        DiffAlignMode::WorldOrigin => Vec3::ZERO,
        DiffAlignMode::BoundingCenter => {
            if base.bounds.is_valid() && target.bounds.is_valid() {
                base.bounds.center() - target.bounds.center()
            } else {
                Vec3::ZERO
            }
        }
    };

    let picker_base = ScenePicker::build(base);
    let picker_target = ScenePicker::build(target);

    let base_tris = collect_world_triangles(base, Vec3::ZERO);
    let target_tris = collect_world_triangles(target, target_offset);

    let search_cap = base
        .bounds
        .diagonal()
        .max(target.bounds.diagonal())
        .max(100.0);

    // 1. 检查新版 target 每个三角形相对旧版 base 的偏差（检测新增/凸起）
    let target_devs: Vec<f32> = target_tris
        .par_iter()
        .map(|tri| {
            let c = (tri.p[0] + tri.p[1] + tri.p[2]) / 3.0;
            let d0 = picker_base.closest_distance_to_world_point(base, tri.p[0], search_cap);
            let d1 = picker_base.closest_distance_to_world_point(base, tri.p[1], search_cap);
            let d2 = picker_base.closest_distance_to_world_point(base, tri.p[2], search_cap);
            let dc = picker_base.closest_distance_to_world_point(base, c, search_cap);
            d0.max(d1).max(d2).max(dc)
        })
        .collect();

    // 2. 检查旧版 base 每个三角形相对新版 target 的偏差（检测被削减/删除）
    let base_devs: Vec<f32> = base_tris
        .par_iter()
        .map(|tri| {
            let p0 = tri.p[0] - target_offset;
            let p1 = tri.p[1] - target_offset;
            let p2 = tri.p[2] - target_offset;
            let c = (p0 + p1 + p2) / 3.0;
            let d0 = picker_target.closest_distance_to_world_point(target, p0, search_cap);
            let d1 = picker_target.closest_distance_to_world_point(target, p1, search_cap);
            let d2 = picker_target.closest_distance_to_world_point(target, p2, search_cap);
            let dc = picker_target.closest_distance_to_world_point(target, c, search_cap);
            d0.max(d1).max(d2).max(dc)
        })
        .collect();

    let mut unchanged_refs = Vec::new();
    let mut added_refs = Vec::new();
    let mut removed_refs = Vec::new();
    let mut max_dev = 0.0_f32;

    for (tri, &dev) in target_tris.iter().zip(target_devs.iter()) {
        if dev < search_cap * 0.99 {
            max_dev = max_dev.max(dev);
        }
        if dev > tol {
            added_refs.push(tri);
        } else {
            unchanged_refs.push(tri);
        }
    }
    for (tri, &dev) in base_tris.iter().zip(base_devs.iter()) {
        if dev < search_cap * 0.99 {
            max_dev = max_dev.max(dev);
        }
        if dev > tol {
            removed_refs.push(tri);
        }
    }

    let stats = DiffStats {
        unchanged_tris: unchanged_refs.len(),
        added_tris: added_refs.len(),
        removed_tris: removed_refs.len(),
        max_deviation_mm: max_dev,
        tolerance_mm: tol,
    };

    let title = format!("3D 差异比对 ({} vs {})", base.title, target.title);
    let mut parts = Vec::new();
    let mut nodes = vec![AssemblyNode {
        id: 0,
        name: title.clone(),
        parent: None,
        children: Vec::new(),
        local_transform: Mat4::IDENTITY,
        world_transform: Mat4::IDENTITY,
        part_index: None,
        explode_vector: Vec3::ZERO,
        visible: true,
        opacity: 1.0,
        source_path: None,
    }];

    let groups: [(&str, &[&WorldTri], [f32; 4], f32); 3] = [
        ("未变更区域 (灰)", &unchanged_refs, COLOR_UNCHANGED, 0.55),
        ("新增 / 凸起 (+绿)", &added_refs, COLOR_ADDED, 1.0),
        ("删除 / 削减 (-红)", &removed_refs, COLOR_REMOVED, 1.0),
    ];

    for (label, list, col, opacity) in groups {
        if let Some(part) = build_diff_part(label, list, col) {
            let pidx = parts.len();
            parts.push(part);
            let nid = nodes.len();
            nodes.push(AssemblyNode {
                id: nid,
                name: format!("{label} ({} 面)", list.len()),
                parent: Some(0),
                children: Vec::new(),
                local_transform: Mat4::IDENTITY,
                world_transform: Mat4::IDENTITY,
                part_index: Some(pidx),
                explode_vector: Vec3::ZERO,
                visible: true,
                opacity,
                source_path: None,
            });
            nodes[0].children.push(nid);
        }
    }

    let mut doc = SceneDocument {
        title,
        source_path: None,
        backend: ParseBackend::PureRustMesh,
        warnings: Vec::new(),
        nodes,
        roots: vec![0],
        parts,
        bounds: Aabb::empty(),
        correction: DisplayCorrection::default(),
    };
    doc.rebuild_transforms_and_bounds();
    (doc, stats)
}
