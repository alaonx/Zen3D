use std::path::PathBuf;

use glam::{DVec3, Mat4, Vec3};
use serde::{Deserialize, Serialize};

/// 3D 轴对齐包围盒（世界坐标，单位 mm）
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Aabb {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Default for Aabb {
    fn default() -> Self {
        Self::empty()
    }
}

impl Aabb {
    pub fn empty() -> Self {
        Self {
            min: [f32::INFINITY; 3],
            max: [f32::NEG_INFINITY; 3],
        }
    }

    pub fn is_valid(&self) -> bool {
        self.min[0] <= self.max[0] && self.min[1] <= self.max[1] && self.min[2] <= self.max[2]
    }

    pub fn include_point(&mut self, p: [f32; 3]) {
        for i in 0..3 {
            if p[i].is_finite() {
                self.min[i] = self.min[i].min(p[i]);
                self.max[i] = self.max[i].max(p[i]);
            }
        }
    }

    pub fn union(&self, other: &Aabb) -> Aabb {
        if !self.is_valid() {
            return *other;
        }
        if !other.is_valid() {
            return *self;
        }
        Aabb {
            min: [
                self.min[0].min(other.min[0]),
                self.min[1].min(other.min[1]),
                self.min[2].min(other.min[2]),
            ],
            max: [
                self.max[0].max(other.max[0]),
                self.max[1].max(other.max[1]),
                self.max[2].max(other.max[2]),
            ],
        }
    }

    pub fn transform(&self, m: Mat4) -> Aabb {
        if !self.is_valid() {
            return Aabb::empty();
        }
        let mut out = Aabb::empty();
        for &x in &[self.min[0], self.max[0]] {
            for &y in &[self.min[1], self.max[1]] {
                for &z in &[self.min[2], self.max[2]] {
                    let p = m.transform_point3(Vec3::new(x, y, z));
                    out.include_point(p.to_array());
                }
            }
        }
        out
    }

    pub fn center(&self) -> Vec3 {
        if !self.is_valid() {
            return Vec3::ZERO;
        }
        Vec3::new(
            (self.min[0] + self.max[0]) * 0.5,
            (self.min[1] + self.max[1]) * 0.5,
            (self.min[2] + self.max[2]) * 0.5,
        )
    }

    pub fn size(&self) -> Vec3 {
        if !self.is_valid() {
            return Vec3::ZERO;
        }
        Vec3::new(
            (self.max[0] - self.min[0]).max(0.0),
            (self.max[1] - self.min[1]).max(0.0),
            (self.max[2] - self.min[2]).max(0.0),
        )
    }

    pub fn diagonal(&self) -> f32 {
        self.size().length()
    }
}

/// 面的解析几何语义（供 CAD 精密测量直读孔径、圆心、平行面间距与夹角）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AnalyticSurface {
    Plane {
        origin: [f64; 3],
        normal: [f64; 3],
    },
    Cylinder {
        origin: [f64; 3],
        axis: [f64; 3],
        radius: f64,
    },
    Cone {
        apex: [f64; 3],
        axis: [f64; 3],
        half_angle: f64,
    },
    Sphere {
        center: [f64; 3],
        radius: f64,
    },
    Torus {
        center: [f64; 3],
        axis: [f64; 3],
        major_radius: f64,
        minor_radius: f64,
    },
    Freeform,
}

impl AnalyticSurface {
    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Plane { .. } => "平面",
            Self::Cylinder { .. } => "圆柱面",
            Self::Cone { .. } => "圆锥面",
            Self::Sphere { .. } => "球面",
            Self::Torus { .. } => "圆环面",
            Self::Freeform => "自由曲面",
        }
    }

    /// 变换至世界坐标系
    pub fn transformed(&self, m: Mat4) -> Self {
        let transform_pt = |p: [f64; 3]| -> [f64; 3] {
            let v = m.transform_point3(Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32));
            [v.x as f64, v.y as f64, v.z as f64]
        };
        let transform_dir = |d: [f64; 3]| -> [f64; 3] {
            let v = m
                .transform_vector3(Vec3::new(d[0] as f32, d[1] as f32, d[2] as f32))
                .normalize_or_zero();
            [v.x as f64, v.y as f64, v.z as f64]
        };
        let scale = m.col(0).truncate().length().max(1e-6) as f64;
        match *self {
            Self::Plane { origin, normal } => Self::Plane {
                origin: transform_pt(origin),
                normal: transform_dir(normal),
            },
            Self::Cylinder {
                origin,
                axis,
                radius,
            } => Self::Cylinder {
                origin: transform_pt(origin),
                axis: transform_dir(axis),
                radius: radius * scale,
            },
            Self::Cone {
                apex,
                axis,
                half_angle,
            } => Self::Cone {
                apex: transform_pt(apex),
                axis: transform_dir(axis),
                half_angle,
            },
            Self::Sphere { center, radius } => Self::Sphere {
                center: transform_pt(center),
                radius: radius * scale,
            },
            Self::Torus {
                center,
                axis,
                major_radius,
                minor_radius,
            } => Self::Torus {
                center: transform_pt(center),
                axis: transform_dir(axis),
                major_radius: major_radius * scale,
                minor_radius: minor_radius * scale,
            },
            Self::Freeform => Self::Freeform,
        }
    }
}

/// 拓扑面片段（引用 PartMesh.indices 中的连续三角形范围）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FaceSpan {
    /// 三角形起始索引（按三角形计，即 indices 偏移为 tri_start * 3）
    pub tri_start: u32,
    pub tri_count: u32,
    /// RGBA 线性/sRGB 表面颜色（0..=1）
    pub color: [f32; 4],
    pub surface: AnalyticSurface,
    /// 表面积 (mm²)
    pub area: f64,
}

/// 拓扑棱边几何类型
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum EdgeKind {
    Line,
    Circle {
        center: [f64; 3],
        normal: [f64; 3],
        radius: f64,
    },
    Curve,
}

/// CAD 拓扑特征边线（真实 B-Rep 棱边或网格折痕边）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgePolyline {
    pub points: Vec<[f32; 3]>,
    pub kind: EdgeKind,
    pub length: f64,
}

/// 实体物理属性（基于 mm / mm² / mm³）
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct MassProperties {
    pub bounds: Aabb,
    /// 实体体积 (mm³)，开放薄壁网格可能为 0 或近似值
    pub volume_mm3: f64,
    /// 表面积 (mm²)
    pub surface_area_mm2: f64,
    /// 重心 (mm)
    pub center_of_mass: [f64; 3],
    /// 是否为闭合实体体积（true 表示精确实体，false 表示开放壳/网格估算）
    pub is_solid_volume: bool,
}

/// 单个零件网格及拓扑信息
#[derive(Debug, Clone)]
pub struct PartMesh {
    pub name: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    /// 每个顶点颜色（RGBA，便于 GPU 单次绘制多色 B-Rep 面）
    pub colors: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
    pub faces: Vec<FaceSpan>,
    pub edges: Vec<EdgePolyline>,
    pub default_color: [f32; 4],
    pub mass: MassProperties,
}

impl PartMesh {
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    pub fn edge_segment_count(&self) -> usize {
        self.edges
            .iter()
            .map(|e| e.points.len().saturating_sub(1))
            .sum()
    }

    /// 按 faces 颜色同步写入顶点颜色缓冲（确保单次 GPU DrawCall 支持多色 B-Rep 面）
    pub fn sync_vertex_colors_from_faces(&mut self) {
        if self.colors.len() != self.positions.len() {
            self.colors = vec![self.default_color; self.positions.len()];
        }
        for face in &self.faces {
            let start = (face.tri_start as usize) * 3;
            let end = start.saturating_add((face.tri_count as usize) * 3).min(self.indices.len());
            for &idx in &self.indices[start..end] {
                if let Some(c) = self.colors.get_mut(idx as usize) {
                    *c = face.color;
                }
            }
        }
    }

    /// 查找某个三角形索引归属的 FaceSpan 下标
    pub fn face_index_for_triangle(&self, tri_idx: u32) -> Option<usize> {
        self.faces
            .binary_search_by(|f| {
                if tri_idx < f.tri_start {
                    std::cmp::Ordering::Greater
                } else if tri_idx >= f.tri_start + f.tri_count {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .ok()
            .or_else(|| {
                self.faces
                    .iter()
                    .position(|f| tri_idx >= f.tri_start && tri_idx < f.tri_start + f.tri_count)
            })
    }
}

/// 装配树节点
#[derive(Debug, Clone)]
pub struct AssemblyNode {
    pub id: usize,
    pub name: String,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    /// 相对父节点的局部变换矩阵
    pub local_transform: Mat4,
    /// 缓存的世界变换矩阵（不含爆炸偏移）
    pub world_transform: Mat4,
    /// 若为零件叶子节点，指向 SceneDocument.parts 中的下标
    pub part_index: Option<usize>,
    /// 爆炸图基础偏移向量（单位 mm，从总质心指向该件质心）
    pub explode_vector: Vec3,
    /// 可见性开关
    pub visible: bool,
    /// 透明度覆盖（1.0 为完全不透明，0.1..1.0 为半透明）
    pub opacity: f32,
    /// 来源文件路径（顶层导入根节点填写）
    pub source_path: Option<PathBuf>,
}

/// 解析使用的后端引擎标签
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParseBackend {
    PureRustMesh,
    PureRustStep,
    OcctKernel,
}

impl ParseBackend {
    pub fn label(&self) -> &'static str {
        match self {
            Self::PureRustMesh => "纯 Rust 网格引擎",
            Self::PureRustStep => "纯 Rust STEP 引擎",
            Self::OcctKernel => "OCCT 工业内核",
        }
    }
}

/// 场景显示校正（一键把躺倒的 Y-Up 模型立起至 Z-Up + 手动覆写无单位头模型的源单位）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnitOverride {
    Millimeter,
    Centimeter,
    Meter,
    Inch,
}

impl Default for UnitOverride {
    fn default() -> Self {
        Self::Millimeter
    }
}

impl UnitOverride {
    pub fn scale_to_mm(self) -> f32 {
        match self {
            Self::Millimeter => 1.0,
            Self::Centimeter => 10.0,
            Self::Meter => 1000.0,
            Self::Inch => 25.4,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Millimeter => "mm",
            Self::Centimeter => "cm (×10)",
            Self::Meter => "m (×1000)",
            Self::Inch => "inch (×25.4)",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Millimeter => "mm",
            Self::Centimeter => "cm",
            Self::Meter => "m",
            Self::Inch => "inch",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayCorrection {
    /// true 表示将 Y-Up 模型绕 X 轴旋转 +90° 立起为 Z-Up
    pub flip_y_to_z: bool,
    pub unit: UnitOverride,
}

impl DisplayCorrection {
    pub fn matrix(self) -> Mat4 {
        let s = Mat4::from_scale(Vec3::splat(self.unit.scale_to_mm()));
        if self.flip_y_to_z {
            Mat4::from_rotation_x(std::f32::consts::FRAC_PI_2) * s
        } else {
            s
        }
    }
}

/// 统一 3D 场景文档（可容纳单模型、复杂装配体或多模型摆阵）
#[derive(Debug, Clone)]
pub struct SceneDocument {
    pub title: String,
    pub source_path: Option<PathBuf>,
    pub backend: ParseBackend,
    pub warnings: Vec<String>,
    pub nodes: Vec<AssemblyNode>,
    pub roots: Vec<usize>,
    pub parts: Vec<PartMesh>,
    pub bounds: Aabb,
    pub correction: DisplayCorrection,
}

impl Default for SceneDocument {
    fn default() -> Self {
        Self::empty()
    }
}

impl SceneDocument {
    pub fn empty() -> Self {
        Self {
            title: "未命名场景".to_string(),
            source_path: None,
            backend: ParseBackend::PureRustMesh,
            warnings: Vec::new(),
            nodes: Vec::new(),
            roots: Vec::new(),
            parts: Vec::new(),
            bounds: Aabb::empty(),
            correction: DisplayCorrection::default(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    pub fn total_triangles(&self) -> usize {
        self.parts.iter().map(|p| p.triangle_count()).sum()
    }

    pub fn total_vertices(&self) -> usize {
        self.parts.iter().map(|p| p.positions.len()).sum()
    }

    pub fn total_edges(&self) -> usize {
        self.parts.iter().map(|p| p.edges.len()).sum()
    }

    /// 判断某节点在装配树上是否实际可见（自身及所有祖先均 visible）
    pub fn is_node_effectively_visible(&self, node_id: usize) -> bool {
        let mut cur = Some(node_id);
        while let Some(id) = cur {
            let Some(n) = self.nodes.get(id) else {
                return false;
            };
            if !n.visible {
                return false;
            }
            cur = n.parent;
        }
        true
    }

    /// 递归更新所有节点的 world_transform、全局 bounds 及爆炸偏移向量
    pub fn rebuild_transforms_and_bounds(&mut self) {
        let root_m = self.correction.matrix();
        let roots = self.roots.clone();
        for root in roots {
            self.update_world_recursive(root, root_m);
        }

        let mut total_bounds = Aabb::empty();
        let mut part_centers: Vec<(usize, Vec3)> = Vec::new();
        for node in &self.nodes {
            if let Some(pidx) = node.part_index {
                if let Some(part) = self.parts.get(pidx) {
                    let wb = part.mass.bounds.transform(node.world_transform);
                    total_bounds = total_bounds.union(&wb);
                    part_centers.push((node.id, wb.center()));
                }
            }
        }
        self.bounds = total_bounds;

        // 计算爆炸图径向偏移向量（相对于整机总中心）
        let scene_center = total_bounds.center();
        let diag = total_bounds.diagonal().max(1.0);
        for (idx, (node_id, pc)) in part_centers.into_iter().enumerate() {
            let mut delta = pc - scene_center;
            if delta.length() < diag * 0.01 {
                // 若零件与总中心重合，分配一个确定性均匀偏移防止重叠
                let angle = (idx as f32) * 2.399_963;
                delta = Vec3::new(angle.cos(), angle.sin(), 0.35) * (diag * 0.12);
            }
            if let Some(n) = self.nodes.get_mut(node_id) {
                n.explode_vector = delta;
            }
        }
    }

    fn update_world_recursive(&mut self, node_id: usize, parent_world: Mat4) {
        let (world, children) = {
            let Some(n) = self.nodes.get_mut(node_id) else {
                return;
            };
            n.world_transform = parent_world * n.local_transform;
            (n.world_transform, n.children.clone())
        };
        for c in children {
            self.update_world_recursive(c, world);
        }
    }

    /// 计算带爆炸系数的节点实际世界变换矩阵
    pub fn effective_node_transform(&self, node_id: usize, explode_factor: f32) -> Mat4 {
        let Some(node) = self.nodes.get(node_id) else {
            return Mat4::IDENTITY;
        };
        if explode_factor.abs() < 1e-5 {
            node.world_transform
        } else {
            Mat4::from_translation(node.explode_vector * (explode_factor * 1.4)) * node.world_transform
        }
    }

    /// 获取全部可见零件的汇总物理属性（包络、体积、表面积、重心）
    pub fn visible_mass_summary(&self, only_node: Option<usize>) -> MassProperties {
        let mut bounds = Aabb::empty();
        let mut vol_sum = 0.0_f64;
        let mut area_sum = 0.0_f64;
        let mut com_weighted = DVec3::ZERO;
        let mut all_solid = true;
        let mut any = false;

        let subtree: Option<std::collections::HashSet<usize>> = only_node.map(|root| {
            let mut set = std::collections::HashSet::new();
            let mut stack = vec![root];
            while let Some(id) = stack.pop() {
                if set.insert(id) {
                    if let Some(n) = self.nodes.get(id) {
                        stack.extend(n.children.iter().copied());
                    }
                }
            }
            set
        });

        for node in &self.nodes {
            if let Some(ref filter) = subtree {
                if !filter.contains(&node.id) {
                    continue;
                }
            } else if !self.is_node_effectively_visible(node.id) {
                continue;
            }

            let Some(pidx) = node.part_index else {
                continue;
            };
            let Some(part) = self.parts.get(pidx) else {
                continue;
            };
            any = true;
            let wb = part.mass.bounds.transform(node.world_transform);
            bounds = bounds.union(&wb);

            let scale_x = node.world_transform.col(0).truncate().length() as f64;
            let scale_y = node.world_transform.col(1).truncate().length() as f64;
            let scale_z = node.world_transform.col(2).truncate().length() as f64;
            let vol_scale = (scale_x * scale_y * scale_z).abs().max(1e-12);
            let area_scale = vol_scale.powf(2.0 / 3.0);

            let v = part.mass.volume_mm3 * vol_scale;
            let a = part.mass.surface_area_mm2 * area_scale;
            vol_sum += v;
            area_sum += a;
            if !part.mass.is_solid_volume {
                all_solid = false;
            }
            let local_com = Vec3::new(
                part.mass.center_of_mass[0] as f32,
                part.mass.center_of_mass[1] as f32,
                part.mass.center_of_mass[2] as f32,
            );
            let wcom = node.world_transform.transform_point3(local_com);
            let weight = if v > 0.0 { v } else { a.max(1.0) };
            com_weighted += DVec3::new(wcom.x as f64, wcom.y as f64, wcom.z as f64) * weight;
        }

        if !any {
            return MassProperties::default();
        }
        let denom = if vol_sum > 0.0 {
            vol_sum
        } else {
            area_sum.max(1.0)
        };
        let com = com_weighted / denom;
        MassProperties {
            bounds,
            volume_mm3: vol_sum,
            surface_area_mm2: area_sum,
            center_of_mass: [com.x, com.y, com.z],
            is_solid_volume: all_solid && vol_sum > 0.0,
        }
    }

    /// 孤立显示指定节点及其子孙（隐藏其他无关节点）
    pub fn isolate_node(&mut self, target_id: usize) {
        let mut keep = std::collections::HashSet::new();
        // 收集所有祖先
        let mut cur = Some(target_id);
        while let Some(id) = cur {
            keep.insert(id);
            cur = self.nodes.get(id).and_then(|n| n.parent);
        }
        // 收集所有子孙
        let mut stack = vec![target_id];
        while let Some(id) = stack.pop() {
            keep.insert(id);
            if let Some(n) = self.nodes.get(id) {
                stack.extend(n.children.iter().copied());
            }
        }
        for n in &mut self.nodes {
            n.visible = keep.contains(&n.id);
        }
    }

    /// 显示全部节点
    pub fn show_all_nodes(&mut self) {
        for n in &mut self.nodes {
            n.visible = true;
            n.opacity = 1.0;
        }
    }

    /// 将另一份场景文档合并追加到当前场景，并沿 X 轴自动留间距整齐摆阵（底面齐平 Z=0）
    pub fn append_arranged(&mut self, mut other: SceneDocument) {
        if other.parts.is_empty() {
            return;
        }
        other.rebuild_transforms_and_bounds();

        let offset = if self.is_empty() || !self.bounds.is_valid() {
            // 首个模型：仅保持原坐标（不强行破坏原始坐标原点，便于精密坐标核对）
            Vec3::ZERO
        } else {
            let cur_size = self.bounds.size();
            let other_size = other.bounds.size();
            let gap = (cur_size.length().max(other_size.length()) * 0.14).max(12.0);
            let target_min_x = self.bounds.max[0] + gap;
            let dx = target_min_x - other.bounds.min[0];
            let dy = self.bounds.center().y - other.bounds.center().y;
            let dz = self.bounds.min[2] - other.bounds.min[2];
            Vec3::new(dx, dy, dz)
        };

        let node_base = self.nodes.len();
        let part_base = self.parts.len();

        for mut node in other.nodes {
            node.id += node_base;
            node.parent = node.parent.map(|p| p + node_base);
            for c in &mut node.children {
                *c += node_base;
            }
            node.part_index = node.part_index.map(|p| p + part_base);
            if node.parent.is_none() && offset.length_squared() > 0.0 {
                node.local_transform = Mat4::from_translation(offset) * node.local_transform;
            }
            self.nodes.push(node);
        }
        for r in other.roots {
            self.roots.push(r + node_base);
        }
        self.parts.extend(other.parts);
        self.warnings.extend(other.warnings);
        if self.title == "未命名场景" || self.title.is_empty() {
            self.title = other.title;
            self.source_path = other.source_path;
            self.backend = other.backend;
        } else {
            self.title = format!("{} 等 {} 个模型", self.title.split(" 等 ").next().unwrap_or(&self.title), self.roots.len());
        }
        self.rebuild_transforms_and_bounds();
    }
}

/// 机械行业高频材质密度表（g/cm³）
#[derive(Debug, Clone, Copy)]
pub struct MaterialPreset {
    pub name: &'static str,
    pub density_g_cm3: f64,
}

pub const MATERIAL_PRESETS: &[MaterialPreset] = &[
    MaterialPreset { name: "碳钢 Q235 / 45#", density_g_cm3: 7.85 },
    MaterialPreset { name: "不锈钢 SUS304", density_g_cm3: 7.93 },
    MaterialPreset { name: "铝合金 6061 / 5052", density_g_cm3: 2.70 },
    MaterialPreset { name: "黄铜 H62 / 紫铜", density_g_cm3: 8.50 },
    MaterialPreset { name: "钛合金 TC4", density_g_cm3: 4.51 },
    MaterialPreset { name: "POM 赛钢", density_g_cm3: 1.41 },
    MaterialPreset { name: "尼龙 PA6", density_g_cm3: 1.14 },
    MaterialPreset { name: "ABS 工程塑料", density_g_cm3: 1.05 },
    MaterialPreset { name: "亚克力 PMMA", density_g_cm3: 1.18 },
];

/// 按体积 (mm³) 与密度 (g/cm³) 计算重量 (克 g)
pub fn estimate_weight_grams(volume_mm3: f64, density_g_cm3: f64) -> f64 {
    let volume_cm3 = volume_mm3 / 1000.0;
    (volume_cm3 * density_g_cm3).max(0.0)
}
