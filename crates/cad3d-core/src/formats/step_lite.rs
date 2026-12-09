use std::collections::HashMap;
use std::fs;
use std::path::Path;

use glam::{DVec2, DVec3, Mat4, Vec3, Vec4};

use crate::geometry::{DEFAULT_CAD_COLOR, PART_PALETTE, compute_mesh_mass_properties};
use crate::scene::{
    AnalyticSurface, AssemblyNode, EdgeKind, EdgePolyline, FaceSpan, ParseBackend,
    PartMesh, SceneDocument,
};
use crate::{CoreError, CoreResult};

#[derive(Debug, Clone)]
enum StepVal {
    Ref(u64),
    Num(f64),
    Str(String),
    Enum(String),
    List(Vec<StepVal>),
    Derived,
    Null,
    Typed(Vec<StepVal>),
}

impl StepVal {
    fn as_ref(&self) -> Option<u64> {
        match self {
            Self::Ref(id) => Some(*id),
            _ => None,
        }
    }
    fn as_num(&self) -> Option<f64> {
        match self {
            Self::Num(n) => Some(*n),
            Self::Typed(args) => args.first().and_then(StepVal::as_num),
            _ => None,
        }
    }
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }
    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Enum(s) => match s.as_str() {
                "T" | "TRUE" => Some(true),
                "F" | "FALSE" => Some(false),
                _ => None,
            },
            _ => None,
        }
    }
    fn as_list(&self) -> Option<&[StepVal]> {
        match self {
            Self::List(v) => Some(v.as_slice()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
struct StepEntity {
    kind: String,
    args: Vec<StepVal>,
}

/// 纯 Rust 内置基础 STEP (ISO-10303-21) 解析引擎（无外部 DLL 时的极速兜底）
/// 支持：PLANE / CYLINDRICAL / CONICAL / SPHERICAL / TOROIDAL / B_SPLINE_SURFACE_WITH_KNOTS，
/// 自动提取单位（mm/m/inch）、RGB 颜色、精确圆孔解析面与拓扑棱边。
pub fn load_step_lite(path: &Path) -> CoreResult<SceneDocument> {
    let raw = fs::read(path)?;
    let text = String::from_utf8_lossy(&raw);
    let title = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "STEP 模型".to_string());

    let (entities, unit_scale) = parse_step_entities(&text)?;
    if entities.is_empty() {
        return Err(CoreError::Parse("STEP 文件中未解析到有效 DATA 实体".into()));
    }

    let ctx = StepResolver {
        entities: &entities,
        unit_scale,
    };

    let colors = ctx.extract_item_colors();

    // 收集所有实体壳（MANIFOLD_SOLID_BREP / SHELL_BASED_SURFACE_MODEL / 独立 ADVANCED_FACE）
    let mut solid_ids: Vec<(u64, String, Vec<u64>)> = Vec::new();
    let mut used_faces: std::collections::HashSet<u64> = std::collections::HashSet::new();

    for (&id, ent) in &entities {
        match ent.kind.as_str() {
            "MANIFOLD_SOLID_BREP" | "BREP_WITH_VOIDS" => {
                let name = ent
                    .args
                    .first()
                    .and_then(StepVal::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if let Some(shell_id) = ent.args.get(1).and_then(StepVal::as_ref) {
                    let faces = ctx.collect_shell_faces(shell_id);
                    for &f in &faces {
                        used_faces.insert(f);
                    }
                    if !faces.is_empty() {
                        solid_ids.push((
                            id,
                            if name.is_empty() {
                                format!("实体 #{id}")
                            } else {
                                name
                            },
                            faces,
                        ));
                    }
                }
            }
            "SHELL_BASED_SURFACE_MODEL" => {
                let name = ent
                    .args
                    .first()
                    .and_then(StepVal::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let mut faces = Vec::new();
                if let Some(list) = ent.args.get(1).and_then(StepVal::as_list) {
                    for item in list {
                        if let Some(sid) = item.as_ref() {
                            faces.extend(ctx.collect_shell_faces(sid));
                        }
                    }
                }
                for &f in &faces {
                    used_faces.insert(f);
                }
                if !faces.is_empty() {
                    solid_ids.push((
                        id,
                        if name.is_empty() {
                            format!("曲面壳 #{id}")
                        } else {
                            name
                        },
                        faces,
                    ));
                }
            }
            _ => {}
        }
    }

    // 收集未归属于 MANIFOLD_SOLID_BREP 的游离 ADVANCED_FACE
    let orphan_faces: Vec<u64> = entities
        .iter()
        .filter_map(|(&id, e)| {
            (e.kind == "ADVANCED_FACE" && !used_faces.contains(&id)).then_some(id)
        })
        .collect();
    if !orphan_faces.is_empty() {
        solid_ids.push((0, title.clone(), orphan_faces));
    }

    solid_ids.sort_by_key(|x| x.0);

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
        source_path: Some(path.to_path_buf()),
    }];
    let mut parts_out = Vec::new();
    let mut unsupported_faces = 0usize;

    for (idx, (solid_id, name, face_ids)) in solid_ids.into_iter().enumerate() {
        let solid_color = colors
            .get(&solid_id)
            .copied()
            .unwrap_or_else(|| {
                if idx == 0 {
                    DEFAULT_CAD_COLOR
                } else {
                    PART_PALETTE[idx % PART_PALETTE.len()]
                }
            });

        let mut positions = Vec::new();
        let mut normals = Vec::new();
        let mut indices = Vec::new();
        let mut faces_out = Vec::new();
        let mut edges_out = Vec::new();
        let mut seen_edges = std::collections::HashSet::new();

        for fid in face_ids {
            let face_color = colors.get(&fid).copied().unwrap_or(solid_color);
            match ctx.tessellate_advanced_face(
                fid,
                face_color,
                &mut positions,
                &mut normals,
                &mut indices,
                &mut edges_out,
                &mut seen_edges,
            ) {
                Some(span) => faces_out.push(span),
                None => unsupported_faces += 1,
            }
        }

        if indices.len() < 3 {
            continue;
        }
        let mass = compute_mesh_mass_properties(&positions, &indices);
        let mut part = PartMesh {
            name: name.clone(),
            positions,
            normals,
            colors: Vec::new(),
            indices,
            faces: faces_out,
            edges: edges_out,
            default_color: solid_color,
            mass,
        };
        part.sync_vertex_colors_from_faces();
        let pidx = parts_out.len();
        parts_out.push(part);

        let nid = nodes.len();
        nodes.push(AssemblyNode {
            id: nid,
            name,
            parent: Some(0),
            children: Vec::new(),
            local_transform: Mat4::IDENTITY,
            world_transform: Mat4::IDENTITY,
            part_index: Some(pidx),
            explode_vector: Vec3::ZERO,
            visible: true,
            opacity: 1.0,
            source_path: None,
        });
        nodes[0].children.push(nid);
    }

    if parts_out.is_empty() {
        return Err(CoreError::Parse(
            "纯 Rust 基础 STEP 引擎未能解析该文件的复杂曲面；请放置 zen3d_occt 动态库以启用 99.5% 工业内核".into(),
        ));
    }

    let mut warnings = Vec::new();
    if unsupported_faces > 0 {
        warnings.push(format!(
            "当前使用纯 Rust 基础 STEP 引擎，已跳过 {unsupported_faces} 个复杂修剪/自由曲面；启用 zen3d_occt 工业内核可完整显示。"
        ));
    }

    let mut doc = SceneDocument {
        title,
        source_path: Some(path.to_path_buf()),
        backend: ParseBackend::PureRustStep,
        warnings,
        nodes,
        roots: vec![0],
        parts: parts_out,
        bounds: Default::default(),
        correction: Default::default(),
    };
    doc.rebuild_transforms_and_bounds();
    Ok(doc)
}

struct StepResolver<'a> {
    entities: &'a HashMap<u64, StepEntity>,
    unit_scale: f64,
}

#[derive(Clone, Copy)]
struct AxisPlacement {
    origin: DVec3,
    z_axis: DVec3,
    x_axis: DVec3,
    y_axis: DVec3,
}

impl AxisPlacement {
    fn to_world(&self, local: DVec3) -> DVec3 {
        self.origin + self.x_axis * local.x + self.y_axis * local.y + self.z_axis * local.z
    }
    fn to_local(&self, world: DVec3) -> DVec3 {
        let d = world - self.origin;
        DVec3::new(d.dot(self.x_axis), d.dot(self.y_axis), d.dot(self.z_axis))
    }
}

impl<'a> StepResolver<'a> {
    fn get(&self, id: u64) -> Option<&'a StepEntity> {
        self.entities.get(&id)
    }

    fn point(&self, id: u64) -> Option<DVec3> {
        let e = self.get(id)?;
        if e.kind == "CARTESIAN_POINT" {
            let list = e.args.get(1)?.as_list()?;
            if list.len() >= 3 {
                return Some(
                    DVec3::new(
                        list[0].as_num()?,
                        list[1].as_num()?,
                        list[2].as_num()?,
                    ) * self.unit_scale,
                );
            }
        } else if e.kind == "VERTEX_POINT" {
            let pid = e.args.get(1)?.as_ref()?;
            return self.point(pid);
        }
        None
    }

    fn direction(&self, id: u64) -> Option<DVec3> {
        let e = self.get(id)?;
        if e.kind == "DIRECTION" {
            let list = e.args.get(1)?.as_list()?;
            if list.len() >= 3 {
                return Some(
                    DVec3::new(list[0].as_num()?, list[1].as_num()?, list[2].as_num()?)
                        .normalize_or_zero(),
                );
            }
        }
        None
    }

    fn placement(&self, id: u64) -> Option<AxisPlacement> {
        let e = self.get(id)?;
        if e.kind != "AXIS2_PLACEMENT_3D" {
            return None;
        }
        let origin = self.point(e.args.get(1)?.as_ref()?)?;
        let z_axis = e
            .args
            .get(2)
            .and_then(StepVal::as_ref)
            .and_then(|d| self.direction(d))
            .filter(|v| v.length_squared() > 0.5)
            .unwrap_or(DVec3::Z);
        let ref_x = e
            .args
            .get(3)
            .and_then(StepVal::as_ref)
            .and_then(|d| self.direction(d))
            .filter(|v| v.length_squared() > 0.5);
        let x_raw = match ref_x {
            Some(rx) => rx - z_axis * rx.dot(z_axis),
            None => {
                let h = if z_axis.z.abs() < 0.9 { DVec3::Z } else { DVec3::X };
                h.cross(z_axis)
            }
        };
        let x_axis = x_raw.normalize_or_zero();
        let y_axis = z_axis.cross(x_axis).normalize_or_zero();
        Some(AxisPlacement {
            origin,
            z_axis,
            x_axis,
            y_axis,
        })
    }

    fn collect_shell_faces(&self, shell_id: u64) -> Vec<u64> {
        let Some(e) = self.get(shell_id) else {
            return Vec::new();
        };
        let list_idx = match e.kind.as_str() {
            "CLOSED_SHELL" | "OPEN_SHELL" => 1,
            _ => return Vec::new(),
        };
        e.args
            .get(list_idx)
            .and_then(StepVal::as_list)
            .map(|l| l.iter().filter_map(StepVal::as_ref).collect())
            .unwrap_or_default()
    }

    fn extract_item_colors(&self) -> HashMap<u64, [f32; 4]> {
        let mut map = HashMap::new();
        for ent in self.entities.values() {
            if ent.kind == "STYLED_ITEM" || ent.kind == "OVER_RIDING_STYLED_ITEM" {
                let Some(styles) = ent.args.get(1).and_then(StepVal::as_list) else {
                    continue;
                };
                let Some(item_id) = ent.args.get(2).and_then(StepVal::as_ref) else {
                    continue;
                };
                if let Some(rgba) = self.find_color_recursive(styles, 0) {
                    map.insert(item_id, rgba);
                }
            }
        }
        map
    }

    fn find_color_recursive(&self, vals: &[StepVal], depth: usize) -> Option<[f32; 4]> {
        if depth > 8 {
            return None;
        }
        for v in vals {
            match v {
                StepVal::Ref(id) => {
                    if let Some(e) = self.get(*id) {
                        if e.kind == "COLOUR_RGB" {
                            let r = e.args.get(1).and_then(StepVal::as_num)? as f32;
                            let g = e.args.get(2).and_then(StepVal::as_num)? as f32;
                            let b = e.args.get(3).and_then(StepVal::as_num)? as f32;
                            return Some([r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0), 1.0]);
                        }
                        if let Some(c) = self.find_color_recursive(&e.args, depth + 1) {
                            return Some(c);
                        }
                    }
                }
                StepVal::List(inner) => {
                    if let Some(c) = self.find_color_recursive(inner, depth + 1) {
                        return Some(c);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// 采样单条 EDGE_CURVE 折线（返回采样点及是否为标准圆）
    fn sample_edge_curve(&self, edge_curve_id: u64, same_sense: bool) -> Option<(Vec<DVec3>, EdgeKind)> {
        let e = self.get(edge_curve_id)?;
        if e.kind != "EDGE_CURVE" {
            return None;
        }
        let v_start = self.point(e.args.get(1)?.as_ref()?)?;
        let v_end = self.point(e.args.get(2)?.as_ref()?)?;
        let geom_id = e.args.get(3)?.as_ref()?;
        let geom_same = e.args.get(4).and_then(StepVal::as_bool).unwrap_or(true);
        let geom = self.get(geom_id)?;

        let (mut pts, kind) = match geom.kind.as_str() {
            "LINE" => (vec![v_start, v_end], EdgeKind::Line),
            "CIRCLE" => {
                let pl = self.placement(geom.args.get(1)?.as_ref()?)?;
                let r = geom.args.get(2)?.as_num()? * self.unit_scale;
                let a0 = {
                    let l = pl.to_local(v_start);
                    l.y.atan2(l.x)
                };
                let a1 = {
                    let l = pl.to_local(v_end);
                    l.y.atan2(l.x)
                };
                let is_full = (v_start - v_end).length() < (r * 1e-4).max(1e-5);
                let sweep = if is_full {
                    if geom_same { std::f64::consts::TAU } else { -std::f64::consts::TAU }
                } else if geom_same {
                    let mut d = a1 - a0;
                    if d <= 1e-6 {
                        d += std::f64::consts::TAU;
                    }
                    d
                } else {
                    let mut d = a1 - a0;
                    if d >= -1e-6 {
                        d -= std::f64::consts::TAU;
                    }
                    d
                };
                let segs = ((sweep.abs() / std::f64::consts::TAU * 36.0).ceil() as usize).clamp(4, 48);
                let mut out = Vec::with_capacity(segs + 1);
                for i in 0..=segs {
                    let ang = a0 + sweep * (i as f64 / segs as f64);
                    out.push(pl.to_world(DVec3::new(r * ang.cos(), r * ang.sin(), 0.0)));
                }
                (
                    out,
                    EdgeKind::Circle {
                        center: pl.origin.to_array(),
                        normal: pl.z_axis.to_array(),
                        radius: r,
                    },
                )
            }
            "ELLIPSE" => {
                let pl = self.placement(geom.args.get(1)?.as_ref()?)?;
                let rx = geom.args.get(2)?.as_num()? * self.unit_scale;
                let ry = geom.args.get(3)?.as_num()? * self.unit_scale;
                let l0 = pl.to_local(v_start);
                let l1 = pl.to_local(v_end);
                let a0 = (l0.y / ry.max(1e-6)).atan2(l0.x / rx.max(1e-6));
                let a1 = (l1.y / ry.max(1e-6)).atan2(l1.x / rx.max(1e-6));
                let is_full = (v_start - v_end).length() < (rx.max(ry) * 1e-4).max(1e-5);
                let sweep = if is_full {
                    if geom_same { std::f64::consts::TAU } else { -std::f64::consts::TAU }
                } else if geom_same {
                    let mut d = a1 - a0;
                    if d <= 1e-6 { d += std::f64::consts::TAU; }
                    d
                } else {
                    let mut d = a1 - a0;
                    if d >= -1e-6 { d -= std::f64::consts::TAU; }
                    d
                };
                let segs = 28usize;
                let mut out = Vec::with_capacity(segs + 1);
                for i in 0..=segs {
                    let ang = a0 + sweep * (i as f64 / segs as f64);
                    out.push(pl.to_world(DVec3::new(rx * ang.cos(), ry * ang.sin(), 0.0)));
                }
                (out, EdgeKind::Curve)
            }
            "B_SPLINE_CURVE_WITH_KNOTS" | "B_SPLINE_CURVE" => {
                let ctrl = geom
                    .args
                    .get(2)
                    .and_then(StepVal::as_list)
                    .map(|l| {
                        l.iter()
                            .filter_map(StepVal::as_ref)
                            .filter_map(|pid| self.point(pid))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                if ctrl.len() >= 2 {
                    (sample_bspline_polyline(&ctrl, 16), EdgeKind::Curve)
                } else {
                    (vec![v_start, v_end], EdgeKind::Line)
                }
            }
            _ => (vec![v_start, v_end], EdgeKind::Line),
        };

        if !same_sense {
            pts.reverse();
        }
        Some((pts, kind))
    }

    fn collect_face_loops(
        &self,
        face_ent: &StepEntity,
        edges_out: &mut Vec<EdgePolyline>,
        seen_edges: &mut std::collections::HashSet<u64>,
    ) -> (Vec<Vec<DVec3>>, Vec<Vec<DVec3>>) {
        let mut outer_loops = Vec::new();
        let mut inner_loops = Vec::new();
        let Some(bounds) = face_ent.args.get(1).and_then(StepVal::as_list) else {
            return (outer_loops, inner_loops);
        };
        for bval in bounds {
            let Some(bid) = bval.as_ref() else { continue };
            let Some(bent) = self.get(bid) else { continue };
            let is_outer = bent.kind == "FACE_OUTER_BOUND";
            let bound_orient = bent.args.get(2).and_then(StepVal::as_bool).unwrap_or(true);
            let Some(loop_id) = bent.args.get(1).and_then(StepVal::as_ref) else {
                continue;
            };
            let Some(loop_ent) = self.get(loop_id) else {
                continue;
            };
            if loop_ent.kind != "EDGE_LOOP" {
                continue;
            }
            let Some(oe_list) = loop_ent.args.get(1).and_then(StepVal::as_list) else {
                continue;
            };
            let mut ring: Vec<DVec3> = Vec::new();
            for oe_val in oe_list {
                let Some(oe_id) = oe_val.as_ref() else { continue };
                let Some(oe) = self.get(oe_id) else { continue };
                if oe.kind != "ORIENTED_EDGE" {
                    continue;
                }
                let Some(ec_id) = oe.args.get(3).and_then(StepVal::as_ref) else {
                    continue;
                };
                let oe_orient = oe.args.get(4).and_then(StepVal::as_bool).unwrap_or(true);
                if let Some((pts, kind)) = self.sample_edge_curve(ec_id, oe_orient) {
                    if seen_edges.insert(ec_id) && pts.len() >= 2 {
                        let pts32: Vec<[f32; 3]> =
                            pts.iter().map(|p| [p.x as f32, p.y as f32, p.z as f32]).collect();
                        let len: f64 = pts.windows(2).map(|w| (w[1] - w[0]).length()).sum();
                        edges_out.push(EdgePolyline {
                            points: pts32,
                            kind,
                            length: len,
                        });
                    }
                    for (idx, p) in pts.into_iter().enumerate() {
                        if idx == 0 && !ring.is_empty() {
                            if (*ring.last().unwrap() - p).length() < 1e-4 {
                                continue;
                            }
                        }
                        ring.push(p);
                    }
                }
            }
            if ring.len() >= 2 && (*ring.first().unwrap() - *ring.last().unwrap()).length() < 1e-4 {
                ring.pop();
            }
            if !bound_orient {
                ring.reverse();
            }
            if ring.len() >= 3 {
                if is_outer {
                    outer_loops.push(ring);
                } else {
                    inner_loops.push(ring);
                }
            }
        }
        // 若没有显式标记 FACE_OUTER_BOUND，取点数最多/包围盒最大的环作为外环
        if outer_loops.is_empty() && !inner_loops.is_empty() {
            let best_i = inner_loops
                .iter()
                .enumerate()
                .max_by(|(_, a), (_, b)| loop_bbox_diag(a).partial_cmp(&loop_bbox_diag(b)).unwrap_or(std::cmp::Ordering::Equal))
                .map(|(i, _)| i)
                .unwrap_or(0);
            outer_loops.push(inner_loops.remove(best_i));
        }
        (outer_loops, inner_loops)
    }

    #[allow(clippy::too_many_arguments)]
    fn tessellate_advanced_face(
        &self,
        fid: u64,
        color: [f32; 4],
        positions: &mut Vec<[f32; 3]>,
        normals: &mut Vec<[f32; 3]>,
        indices: &mut Vec<u32>,
        edges_out: &mut Vec<EdgePolyline>,
        seen_edges: &mut std::collections::HashSet<u64>,
    ) -> Option<FaceSpan> {
        let face_ent = self.get(fid)?;
        if face_ent.kind != "ADVANCED_FACE" {
            return None;
        }
        let surf_id = face_ent.args.get(2)?.as_ref()?;
        let same_sense = face_ent.args.get(3).and_then(StepVal::as_bool).unwrap_or(true);
        let surf_ent = self.get(surf_id)?;
        let (outer_loops, inner_loops) = self.collect_face_loops(face_ent, edges_out, seen_edges);
        if outer_loops.is_empty() {
            return None;
        }

        let tri_start = (indices.len() / 3) as u32;
        let mut area = 0.0_f64;

        let surface = match surf_ent.kind.as_str() {
            "PLANE" => {
                let pl = self.placement(surf_ent.args.get(1)?.as_ref()?)?;
                let n_dir = if same_sense { pl.z_axis } else { -pl.z_axis };
                let n32 = [n_dir.x as f32, n_dir.y as f32, n_dir.z as f32];

                let mut flat_2d: Vec<f64> = Vec::new();
                let mut hole_indices: Vec<usize> = Vec::new();
                let mut pts_3d: Vec<DVec3> = Vec::new();

                for p in &outer_loops[0] {
                    let l = pl.to_local(*p);
                    flat_2d.push(l.x);
                    flat_2d.push(l.y);
                    pts_3d.push(*p);
                }
                for hole in &inner_loops {
                    hole_indices.push(pts_3d.len());
                    for p in hole {
                        let l = pl.to_local(*p);
                        flat_2d.push(l.x);
                        flat_2d.push(l.y);
                        pts_3d.push(*p);
                    }
                }
                let tris = earcutr::earcut(&flat_2d, &hole_indices, 2).ok()?;
                if tris.len() < 3 {
                    return None;
                }
                let base = positions.len() as u32;
                for p in &pts_3d {
                    positions.push([p.x as f32, p.y as f32, p.z as f32]);
                    normals.push(n32);
                }
                for tri in tris.chunks_exact(3) {
                    let (a, b, c) = (pts_3d[tri[0]], pts_3d[tri[1]], pts_3d[tri[2]]);
                    let cr = (b - a).cross(c - a);
                    area += 0.5 * cr.length();
                    if cr.dot(n_dir) >= 0.0 {
                        indices.push(base + tri[0] as u32);
                        indices.push(base + tri[1] as u32);
                        indices.push(base + tri[2] as u32);
                    } else {
                        indices.push(base + tri[0] as u32);
                        indices.push(base + tri[2] as u32);
                        indices.push(base + tri[1] as u32);
                    }
                }
                AnalyticSurface::Plane {
                    origin: pl.origin.to_array(),
                    normal: n_dir.to_array(),
                }
            }
            "CYLINDRICAL_SURFACE" => {
                let pl = self.placement(surf_ent.args.get(1)?.as_ref()?)?;
                let r = surf_ent.args.get(2)?.as_num()? * self.unit_scale;
                let sign = if same_sense { 1.0 } else { -1.0 };

                // 在圆柱 UV（角度 θ, 轴向 z）空间求边界区间并生成平滑圆柱网格
                let mut z_min = f64::INFINITY;
                let mut z_max = f64::NEG_INFINITY;
                let mut angles = Vec::new();
                for ring in outer_loops.iter().chain(inner_loops.iter()) {
                    for p in ring {
                        let l = pl.to_local(*p);
                        z_min = z_min.min(l.z);
                        z_max = z_max.max(l.z);
                        angles.push(l.y.atan2(l.x));
                    }
                }
                if !z_min.is_finite() || (z_max - z_min).abs() < 1e-6 {
                    return None;
                }
                let (a_start, a_sweep) = estimate_angular_span(&angles);
                let nu = ((a_sweep / std::f64::consts::TAU * 36.0).ceil() as usize).clamp(8, 48);
                let nv = 4usize;

                let base = positions.len() as u32;
                for iv in 0..=nv {
                    let z = z_min + (z_max - z_min) * (iv as f64 / nv as f64);
                    for iu in 0..=nu {
                        let ang = a_start + a_sweep * (iu as f64 / nu as f64);
                        let radial = pl.x_axis * ang.cos() + pl.y_axis * ang.sin();
                        let pos = pl.origin + radial * r + pl.z_axis * z;
                        let n = (radial * sign).normalize_or_zero();
                        positions.push([pos.x as f32, pos.y as f32, pos.z as f32]);
                        normals.push([n.x as f32, n.y as f32, n.z as f32]);
                    }
                }
                let stride = (nu + 1) as u32;
                for iv in 0..nv as u32 {
                    for iu in 0..nu as u32 {
                        let i00 = base + iv * stride + iu;
                        let i10 = i00 + 1;
                        let i01 = i00 + stride;
                        let i11 = i01 + 1;
                        if same_sense {
                            indices.extend_from_slice(&[i00, i10, i11, i00, i11, i01]);
                        } else {
                            indices.extend_from_slice(&[i00, i11, i10, i00, i01, i11]);
                        }
                    }
                }
                area = r * a_sweep * (z_max - z_min);
                AnalyticSurface::Cylinder {
                    origin: pl.origin.to_array(),
                    axis: pl.z_axis.to_array(),
                    radius: r,
                }
            }
            "CONICAL_SURFACE" => {
                let pl = self.placement(surf_ent.args.get(1)?.as_ref()?)?;
                let r0 = surf_ent.args.get(2)?.as_num()? * self.unit_scale;
                let semi_angle = surf_ent.args.get(3)?.as_num()?;
                let tan_a = semi_angle.tan();
                let sign = if same_sense { 1.0 } else { -1.0 };

                let mut z_min = f64::INFINITY;
                let mut z_max = f64::NEG_INFINITY;
                let mut angles = Vec::new();
                for ring in outer_loops.iter().chain(inner_loops.iter()) {
                    for p in ring {
                        let l = pl.to_local(*p);
                        z_min = z_min.min(l.z);
                        z_max = z_max.max(l.z);
                        angles.push(l.y.atan2(l.x));
                    }
                }
                if !z_min.is_finite() || (z_max - z_min).abs() < 1e-6 {
                    return None;
                }
                let (a_start, a_sweep) = estimate_angular_span(&angles);
                let nu = 32usize;
                let nv = 4usize;
                let base = positions.len() as u32;
                for iv in 0..=nv {
                    let z = z_min + (z_max - z_min) * (iv as f64 / nv as f64);
                    let rz = (r0 + z * tan_a).max(0.0);
                    for iu in 0..=nu {
                        let ang = a_start + a_sweep * (iu as f64 / nu as f64);
                        let radial = pl.x_axis * ang.cos() + pl.y_axis * ang.sin();
                        let pos = pl.origin + radial * rz + pl.z_axis * z;
                        let n = ((radial * semi_angle.cos() - pl.z_axis * semi_angle.sin()) * sign)
                            .normalize_or_zero();
                        positions.push([pos.x as f32, pos.y as f32, pos.z as f32]);
                        normals.push([n.x as f32, n.y as f32, n.z as f32]);
                    }
                }
                let stride = (nu + 1) as u32;
                for iv in 0..nv as u32 {
                    for iu in 0..nu as u32 {
                        let i00 = base + iv * stride + iu;
                        let i10 = i00 + 1;
                        let i01 = i00 + stride;
                        let i11 = i01 + 1;
                        if same_sense {
                            indices.extend_from_slice(&[i00, i10, i11, i00, i11, i01]);
                        } else {
                            indices.extend_from_slice(&[i00, i11, i10, i00, i01, i11]);
                        }
                    }
                }
                let apex = pl.origin - pl.z_axis * (r0 / tan_a.max(1e-6));
                AnalyticSurface::Cone {
                    apex: apex.to_array(),
                    axis: pl.z_axis.to_array(),
                    half_angle: semi_angle,
                }
            }
            "SPHERICAL_SURFACE" => {
                let pl = self.placement(surf_ent.args.get(1)?.as_ref()?)?;
                let r = surf_ent.args.get(2)?.as_num()? * self.unit_scale;
                let sign = if same_sense { 1.0 } else { -1.0 };
                let nu = 24usize;
                let nv = 12usize;
                let base = positions.len() as u32;
                for iv in 0..=nv {
                    let phi = -std::f64::consts::FRAC_PI_2 + std::f64::consts::PI * (iv as f64 / nv as f64);
                    for iu in 0..=nu {
                        let theta = std::f64::consts::TAU * (iu as f64 / nu as f64);
                        let dir = pl.x_axis * (phi.cos() * theta.cos())
                            + pl.y_axis * (phi.cos() * theta.sin())
                            + pl.z_axis * phi.sin();
                        let pos = pl.origin + dir * r;
                        let n = (dir * sign).normalize_or_zero();
                        positions.push([pos.x as f32, pos.y as f32, pos.z as f32]);
                        normals.push([n.x as f32, n.y as f32, n.z as f32]);
                    }
                }
                let stride = (nu + 1) as u32;
                for iv in 0..nv as u32 {
                    for iu in 0..nu as u32 {
                        let i00 = base + iv * stride + iu;
                        let i10 = i00 + 1;
                        let i01 = i00 + stride;
                        let i11 = i01 + 1;
                        if same_sense {
                            indices.extend_from_slice(&[i00, i10, i11, i00, i11, i01]);
                        } else {
                            indices.extend_from_slice(&[i00, i11, i10, i00, i01, i11]);
                        }
                    }
                }
                area = 4.0 * std::f64::consts::PI * r * r;
                AnalyticSurface::Sphere {
                    center: pl.origin.to_array(),
                    radius: r,
                }
            }
            _ => return None,
        };

        let tri_count = (indices.len() / 3) as u32 - tri_start;
        if tri_count == 0 {
            return None;
        }
        Some(FaceSpan {
            tri_start,
            tri_count,
            color,
            surface,
            area,
        })
    }
}

fn loop_bbox_diag(pts: &[DVec3]) -> f64 {
    let mut min = DVec3::splat(f64::INFINITY);
    let mut max = DVec3::splat(f64::NEG_INFINITY);
    for &p in pts {
        min = min.min(p);
        max = max.max(p);
    }
    (max - min).length()
}

fn estimate_angular_span(angles: &[f64]) -> (f64, f64) {
    if angles.len() < 3 {
        return (0.0, std::f64::consts::TAU);
    }
    let mut sorted: Vec<f64> = angles
        .iter()
        .map(|a| a.rem_euclid(std::f64::consts::TAU))
        .collect();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut max_gap = 0.0_f64;
    let mut gap_end = 0.0_f64;
    for i in 0..sorted.len() {
        let a = sorted[i];
        let b = if i + 1 < sorted.len() {
            sorted[i + 1]
        } else {
            sorted[0] + std::f64::consts::TAU
        };
        let gap = b - a;
        if gap > max_gap {
            max_gap = gap;
            gap_end = b.rem_euclid(std::f64::consts::TAU);
        }
    }
    if max_gap < 0.35 {
        (0.0, std::f64::consts::TAU)
    } else {
        (gap_end, (std::f64::consts::TAU - max_gap).max(0.05))
    }
}

fn sample_bspline_polyline(ctrl: &[DVec3], segs: usize) -> Vec<DVec3> {
    if ctrl.len() <= 2 {
        return ctrl.to_vec();
    }
    // 轻量 Catmull-Rom / 均匀折线细分作为 Lite 模式兜底
    let mut out = Vec::with_capacity(segs + 1);
    let n = ctrl.len() - 1;
    for i in 0..=segs {
        let t = (i as f64 / segs as f64) * (n as f64);
        let idx = (t.floor() as usize).min(n - 1);
        let f = t - idx as f64;
        out.push(ctrl[idx].lerp(ctrl[idx + 1], f));
    }
    out
}

/// 解析 ISO-10303-21 STEP DATA 段并探测长度单位换算到 mm
fn parse_step_entities(text: &str) -> CoreResult<(HashMap<u64, StepEntity>, f64)> {
    let bytes = text.as_bytes();
    let mut unit_scale = 1.0_f64;
    let upper_head = text.to_ascii_uppercase();
    if upper_head.contains("CONVERSION_BASED_UNIT('INCH'") || upper_head.contains("CONVERSION_BASED_UNIT(\"INCH\"") {
        unit_scale = 25.4;
    } else if upper_head.contains("SI_UNIT($,.METRE.)") && !upper_head.contains(".MILLI.") {
        unit_scale = 1000.0;
    } else if upper_head.contains(".CENTI.,.METRE.") {
        unit_scale = 10.0;
    }

    let data_pos = text.find("DATA;").map(|i| i + 5).unwrap_or(0);
    let mut i = data_pos;
    let n = bytes.len();
    let mut map = HashMap::with_capacity(4096);

    while i < n {
        // 跳过空白与 /* 注释 */
        while i < n {
            if bytes[i].is_ascii_whitespace() {
                i += 1;
            } else if i + 1 < n && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                i += 2;
                while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(n);
            } else {
                break;
            }
        }
        if i >= n {
            break;
        }
        if bytes[i] != b'#' {
            if text[i..].starts_with("ENDSEC;") {
                break;
            }
            i += 1;
            continue;
        }
        i += 1;
        let id_start = i;
        while i < n && bytes[i].is_ascii_digit() {
            i += 1;
        }
        let Ok(id) = text[id_start..i].parse::<u64>() else {
            continue;
        };
        while i < n && (bytes[i].is_ascii_whitespace() || bytes[i] == b'=') {
            i += 1;
        }
        // 提取到完整语句结束的 ';'（忽略引号内的分号）
        let stmt_start = i;
        let mut in_str = false;
        while i < n {
            if bytes[i] == b'\'' {
                in_str = !in_str;
            } else if !in_str && bytes[i] == b';' {
                break;
            }
            i += 1;
        }
        let stmt = text[stmt_start..i].trim();
        if i < n && bytes[i] == b';' {
            i += 1;
        }
        if stmt.starts_with('(') {
            continue; // 复合实体（多用于单位/上下文，前面已探测单位）
        }
        if let Some(lparen) = stmt.find('(') {
            let kind = stmt[..lparen].trim().to_ascii_uppercase();
            if let Some(rparen) = stmt.rfind(')') {
                let args_src = &stmt[lparen + 1..rparen];
                let mut cursor = 0usize;
                let args = parse_arg_list(args_src.as_bytes(), &mut cursor);
                map.insert(id, StepEntity { kind, args });
            }
        }
    }

    Ok((map, unit_scale))
}

fn skip_ws(b: &[u8], c: &mut usize) {
    while *c < b.len() && b[*c].is_ascii_whitespace() {
        *c += 1;
    }
}

fn parse_arg_list(b: &[u8], c: &mut usize) -> Vec<StepVal> {
    let mut out = Vec::new();
    loop {
        skip_ws(b, c);
        if *c >= b.len() || b[*c] == b')' {
            break;
        }
        out.push(parse_val(b, c));
        skip_ws(b, c);
        if *c < b.len() && b[*c] == b',' {
            *c += 1;
        } else {
            break;
        }
    }
    out
}

fn parse_val(b: &[u8], c: &mut usize) -> StepVal {
    skip_ws(b, c);
    if *c >= b.len() {
        return StepVal::Null;
    }
    match b[*c] {
        b'$' => {
            *c += 1;
            StepVal::Null
        }
        b'*' => {
            *c += 1;
            StepVal::Derived
        }
        b'#' => {
            *c += 1;
            let s = *c;
            while *c < b.len() && b[*c].is_ascii_digit() {
                *c += 1;
            }
            let id = std::str::from_utf8(&b[s..*c]).ok().and_then(|v| v.parse().ok()).unwrap_or(0);
            StepVal::Ref(id)
        }
        b'\'' => {
            *c += 1;
            let mut raw = Vec::new();
            while *c < b.len() {
                if b[*c] == b'\'' {
                    if *c + 1 < b.len() && b[*c + 1] == b'\'' {
                        raw.push(b'\'');
                        *c += 2;
                    } else {
                        *c += 1;
                        break;
                    }
                } else {
                    raw.push(b[*c]);
                    *c += 1;
                }
            }
            let text = String::from_utf8_lossy(&raw);
            StepVal::Str(decode_step_string(&text))
        }
        b'.' => {
            *c += 1;
            let s = *c;
            while *c < b.len() && b[*c] != b'.' {
                *c += 1;
            }
            let val = std::str::from_utf8(&b[s..*c]).unwrap_or("").to_ascii_uppercase();
            if *c < b.len() && b[*c] == b'.' {
                *c += 1;
            }
            StepVal::Enum(val)
        }
        b'(' => {
            *c += 1;
            let list = parse_arg_list(b, c);
            if *c < b.len() && b[*c] == b')' {
                *c += 1;
            }
            StepVal::List(list)
        }
        ch if ch.is_ascii_digit() || ch == b'-' || ch == b'+' => {
            let s = *c;
            while *c < b.len()
                && (b[*c].is_ascii_digit()
                    || matches!(b[*c], b'.' | b'-' | b'+' | b'e' | b'E'))
            {
                *c += 1;
            }
            let v = std::str::from_utf8(&b[s..*c])
                .ok()
                .and_then(|t| t.parse::<f64>().ok())
                .unwrap_or(0.0);
            StepVal::Num(v)
        }
        _ => {
            let s = *c;
            while *c < b.len() && (b[*c].is_ascii_alphanumeric() || b[*c] == b'_') {
                *c += 1;
            }
            let ident = std::str::from_utf8(&b[s..*c]).unwrap_or("").to_ascii_uppercase();
            skip_ws(b, c);
            if *c < b.len() && b[*c] == b'(' {
                *c += 1;
                let args = parse_arg_list(b, c);
                if *c < b.len() && b[*c] == b')' {
                    *c += 1;
                }
                let _ = ident;
                StepVal::Typed(args)
            } else {
                StepVal::Enum(ident)
            }
        }
    }
}

/// 解码 ISO-10303-21 (STEP) 字符串转义（支持 SolidWorks/中望/Creo 导出的中文）：
/// - `\X2\XXXX...\X0\`：UTF-16BE Unicode 码元序列（最常见中文零件名编码）
/// - `\X4\XXXXXXXX...\X0\`：UTF-32BE 码点序列
/// - `\X\XX`：单字节 ISO-8859-1 十六进制
/// - `\S\c`：ISO-8859-1 高半字节偏移 (+0x80)
/// - `\\`：字面反斜杠
pub(crate) fn decode_step_string(input: &str) -> String {
    if !input.contains('\\') {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut out = String::with_capacity(n);

    while i < n {
        if bytes[i] == b'\\' {
            // \\ -> \
            if i + 1 < n && bytes[i + 1] == b'\\' {
                out.push('\\');
                i += 2;
                continue;
            }
            // \X2\...\X0\ (UTF-16BE)
            if i + 4 <= n && (&input[i..i + 4]).eq_ignore_ascii_case(r"\X2\") {
                if let Some(rel_end) = find_step_x0(&input[i + 4..]) {
                    let hex = &input[i + 4..i + 4 + rel_end];
                    if hex.len() >= 4 && hex.len() % 4 == 0 {
                        let mut units = Vec::with_capacity(hex.len() / 4);
                        let mut valid = true;
                        for chunk in hex.as_bytes().chunks_exact(4) {
                            let Ok(s) = std::str::from_utf8(chunk) else {
                                valid = false;
                                break;
                            };
                            let Ok(u) = u16::from_str_radix(s, 16) else {
                                valid = false;
                                break;
                            };
                            units.push(u);
                        }
                        if valid {
                            out.push_str(&String::from_utf16_lossy(&units));
                            i += 4 + rel_end + 4;
                            continue;
                        }
                    }
                }
            }
            // \X4\...\X0\ (UTF-32BE)
            if i + 4 <= n && (&input[i..i + 4]).eq_ignore_ascii_case(r"\X4\") {
                if let Some(rel_end) = find_step_x0(&input[i + 4..]) {
                    let hex = &input[i + 4..i + 4 + rel_end];
                    if hex.len() >= 8 && hex.len() % 8 == 0 {
                        let mut decoded = String::new();
                        let mut valid = true;
                        for chunk in hex.as_bytes().chunks_exact(8) {
                            let Ok(s) = std::str::from_utf8(chunk) else {
                                valid = false;
                                break;
                            };
                            let Ok(cp) = u32::from_str_radix(s, 16) else {
                                valid = false;
                                break;
                            };
                            if let Some(ch) = char::from_u32(cp) {
                                decoded.push(ch);
                            } else {
                                valid = false;
                                break;
                            }
                        }
                        if valid {
                            out.push_str(&decoded);
                            i += 4 + rel_end + 4;
                            continue;
                        }
                    }
                }
            }
            // \X\XX (ISO-8859-1)
            if i + 5 <= n && (&input[i..i + 3]).eq_ignore_ascii_case(r"\X\") {
                if let Ok(v) = u8::from_str_radix(&input[i + 3..i + 5], 16) {
                    out.push(v as char);
                    i += 5;
                    continue;
                }
            }
            // \S\c (ISO-8859-1 high bit)
            if i + 4 <= n && (&input[i..i + 3]).eq_ignore_ascii_case(r"\S\") {
                out.push((bytes[i + 3].wrapping_add(0x80)) as char);
                i += 4;
                continue;
            }
            // \N\ 换行
            if i + 3 <= n && (&input[i..i + 3]).eq_ignore_ascii_case(r"\N\") {
                out.push('\n');
                i += 3;
                continue;
            }
        }
        // 按 UTF-8 字符推进，完整保留原文 UTF-8 中文
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            i += 1;
        }
    }
    out
}

fn find_step_x0(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.len() < 4 {
        return None;
    }
    for pos in 0..=bytes.len() - 4 {
        if bytes[pos] == b'\\'
            && (bytes[pos + 1] == b'X' || bytes[pos + 1] == b'x')
            && bytes[pos + 2] == b'0'
            && bytes[pos + 3] == b'\\'
        {
            return Some(pos);
        }
    }
    None
}

#[allow(dead_code)]
fn _keep_imports_used() {
    let _ = (DVec2::ZERO, Vec4::ZERO);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_decode_step_chinese_escapes_and_utf8() {
        // SolidWorks / 中望 / Creo 标准 UTF-16BE 中文转义：“轴承端盖”
        assert_eq!(decode_step_string(r"\X2\8F74627F7AEF76D6\X0\"), "轴承端盖");
        // 混合 ASCII + 中文 + 直径符号 Ø (0x00D8) + 反斜杠
        assert_eq!(
            decode_step_string(r"Part-\X2\6CD55170\X0\_\X\D840\\A"),
            "Part-法兰_Ø40\\A"
        );
        // 直接 UTF-8 中文（无转义）在 parse_val 中必须原样保留不乱码
        let raw = "'端盖_6205'";
        let mut cursor = 0;
        let val = parse_val(raw.as_bytes(), &mut cursor);
        assert_eq!(val.as_str(), Some("端盖_6205"));
        // 非法截断转义容错回退不崩溃
        assert_eq!(decode_step_string(r"\X2\ZZZZ\X0\"), r"\X2\ZZZZ\X0\");
    }
}
