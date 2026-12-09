pub mod bvh;
pub mod diff;
pub mod formats;
pub mod geometry;
pub mod measure;
pub mod occt_ffi;
pub mod scene;

use std::path::{Path, PathBuf};

use glam::{Mat4, Vec3};
use thiserror::Error;

use crate::geometry::finalize_part_mesh;
use crate::scene::{AssemblyNode, MassProperties, ParseBackend, PartMesh, SceneDocument};

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("文件读写错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("不支持的 3D 文件格式: .{0}")]
    UnsupportedFormat(String),
    #[error("模型解析失败: {0}")]
    Parse(String),
    #[error("{0}")]
    NeedsOcctKernel(String),
}

pub type CoreResult<T> = Result<T, CoreError>;

/// 加载单个 3D 文件
pub fn load_file(path: &Path) -> CoreResult<SceneDocument> {
    formats::load_scene_file(path)
}

/// 批量加载多个文件或文件夹（自然顺序排序，自动多模型摆阵）
pub fn load_paths(paths: &[PathBuf]) -> CoreResult<SceneDocument> {
    let mut files = Vec::new();
    for p in paths {
        if p.is_dir() {
            if let Ok(rd) = std::fs::read_dir(p) {
                let mut dir_files: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|f| f.is_file() && formats::is_supported_3d_file(f))
                    .collect();
                dir_files.sort();
                files.extend(dir_files);
            }
        } else if p.is_file() && formats::is_supported_3d_file(p) {
            files.push(p.clone());
        }
    }

    if files.is_empty() {
        return Err(CoreError::Parse("未找到可支持的 3D 模型文件".into()));
    }

    if files.len() == 1 {
        return load_file(&files[0]);
    }

    let mut combined = SceneDocument::empty();
    let mut first_err = None;
    for f in &files {
        match load_file(f) {
            Ok(doc) => combined.append_arranged(doc),
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e);
                } else {
                    combined
                        .warnings
                        .push(format!("{}: {e}", f.file_name().unwrap_or_default().to_string_lossy()));
                }
            }
        }
    }
    if combined.is_empty() {
        return Err(first_err.unwrap_or_else(|| CoreError::Parse("所有文件均解析失败".into())));
    }
    Ok(combined)
}

/// 生成一套内置精密机械法兰轴承座演示装配体（供零模型时一键体验全部审图/剖切/孔径测量/爆炸功能，也用于公开开源截图完全脱敏）
pub fn create_demo_assembly() -> SceneDocument {
    // 1. 底座法兰板（120×80×16 mm）
    let mut base_plate = make_box_mesh("底座法兰板 (Q235)", 120.0, 80.0, 16.0, [0.74, 0.78, 0.84, 1.0]);
    finalize_part_mesh(&mut base_plate, 28.0);

    // 2. 中心轴承座筒（外径 Ø56，内孔 Ø32，高 48 mm）
    let mut housing = make_hollow_cylinder_mesh("主轴承套筒 (SUS304)", 28.0, 16.0, 48.0, 48, [0.60, 0.72, 0.86, 1.0]);
    finalize_part_mesh(&mut housing, 28.0);

    // 3. 精密传动轴（直径 Ø30，长 76 mm）
    let mut shaft = make_cylinder_mesh("精密主轴 (45#钢)", 15.0, 76.0, 40, [0.85, 0.76, 0.62, 1.0]);
    finalize_part_mesh(&mut shaft, 28.0);

    // 4. 顶部压盖环（外径 Ø64，内孔 Ø32，高 10 mm）
    let mut cap = make_hollow_cylinder_mesh("端面压盖 (6061铝)", 32.0, 16.0, 10.0, 48, [0.68, 0.80, 0.74, 1.0]);
    finalize_part_mesh(&mut cap, 28.0);

    // 5. 四颗 M8 内六角螺栓（直径 Ø8，高 22 mm）
    let mut bolt = make_cylinder_mesh("M8 紧固螺栓", 4.0, 22.0, 24, [0.46, 0.52, 0.62, 1.0]);
    finalize_part_mesh(&mut bolt, 28.0);

    let parts = vec![base_plate, housing, shaft, cap, bolt];
    let mut nodes = vec![
        AssemblyNode {
            id: 0,
            name: "精密轴承座总成 (演示装配体)".to_string(),
            parent: None,
            children: vec![1, 2, 3, 4, 5],
            local_transform: Mat4::IDENTITY,
            world_transform: Mat4::IDENTITY,
            part_index: None,
            explode_vector: Vec3::ZERO,
            visible: true,
            opacity: 1.0,
            source_path: None,
        },
        AssemblyNode {
            id: 1,
            name: "底座法兰板 (120×80×16)".to_string(),
            parent: Some(0),
            children: Vec::new(),
            local_transform: Mat4::from_translation(Vec3::new(0.0, 0.0, 8.0)),
            world_transform: Mat4::IDENTITY,
            part_index: Some(0),
            explode_vector: Vec3::ZERO,
            visible: true,
            opacity: 1.0,
            source_path: None,
        },
        AssemblyNode {
            id: 2,
            name: "主轴承套筒 (Ø56/Ø32×48)".to_string(),
            parent: Some(0),
            children: Vec::new(),
            local_transform: Mat4::from_translation(Vec3::new(0.0, 0.0, 16.0)),
            world_transform: Mat4::IDENTITY,
            part_index: Some(1),
            explode_vector: Vec3::ZERO,
            visible: true,
            opacity: 1.0,
            source_path: None,
        },
        AssemblyNode {
            id: 3,
            name: "精密主轴 (Ø30×76)".to_string(),
            parent: Some(0),
            children: Vec::new(),
            local_transform: Mat4::from_translation(Vec3::new(0.0, 0.0, 10.0)),
            world_transform: Mat4::IDENTITY,
            part_index: Some(2),
            explode_vector: Vec3::ZERO,
            visible: true,
            opacity: 1.0,
            source_path: None,
        },
        AssemblyNode {
            id: 4,
            name: "端面压盖 (Ø64×10)".to_string(),
            parent: Some(0),
            children: Vec::new(),
            local_transform: Mat4::from_translation(Vec3::new(0.0, 0.0, 64.0)),
            world_transform: Mat4::IDENTITY,
            part_index: Some(3),
            explode_vector: Vec3::ZERO,
            visible: true,
            opacity: 1.0,
            source_path: None,
        },
        AssemblyNode {
            id: 5,
            name: "紧固件组 (4×M8)".to_string(),
            parent: Some(0),
            children: vec![6, 7, 8, 9],
            local_transform: Mat4::IDENTITY,
            world_transform: Mat4::IDENTITY,
            part_index: None,
            explode_vector: Vec3::ZERO,
            visible: true,
            opacity: 1.0,
            source_path: None,
        },
    ];

    let bolt_pos = [
        (-46.0, -26.0, 0.0),
        (46.0, -26.0, 0.0),
        (46.0, 26.0, 0.0),
        (-46.0, 26.0, 0.0),
    ];
    for (i, (x, y, z)) in bolt_pos.into_iter().enumerate() {
        nodes.push(AssemblyNode {
            id: 6 + i,
            name: format!("M8 螺栓 #{}", i + 1),
            parent: Some(5),
            children: Vec::new(),
            local_transform: Mat4::from_translation(Vec3::new(x, y, z)),
            world_transform: Mat4::IDENTITY,
            part_index: Some(4),
            explode_vector: Vec3::ZERO,
            visible: true,
            opacity: 1.0,
            source_path: None,
        });
    }

    let mut doc = SceneDocument {
        title: "精密轴承座总成 (演示装配体)".to_string(),
        source_path: None,
        backend: ParseBackend::PureRustMesh,
        warnings: Vec::new(),
        nodes,
        roots: vec![0],
        parts,
        bounds: Default::default(),
        correction: Default::default(),
    };
    doc.rebuild_transforms_and_bounds();
    doc
}

fn make_box_mesh(name: &str, lx: f32, ly: f32, lz: f32, color: [f32; 4]) -> PartMesh {
    let (hx, hy, hz) = (lx * 0.5, ly * 0.5, lz * 0.5);
    let faces_def = [
        // +Z
        ([0.0, 0.0, 1.0], [[-hx, -hy, hz], [hx, -hy, hz], [hx, hy, hz], [-hx, hy, hz]]),
        // -Z
        ([0.0, 0.0, -1.0], [[-hx, hy, -hz], [hx, hy, -hz], [hx, -hy, -hz], [-hx, -hy, -hz]]),
        // +X
        ([1.0, 0.0, 0.0], [[hx, -hy, -hz], [hx, hy, -hz], [hx, hy, hz], [hx, -hy, hz]]),
        // -X
        ([-1.0, 0.0, 0.0], [[-hx, hy, -hz], [-hx, -hy, -hz], [-hx, -hy, hz], [-hx, hy, hz]]),
        // +Y
        ([0.0, 1.0, 0.0], [[hx, hy, -hz], [-hx, hy, -hz], [-hx, hy, hz], [hx, hy, hz]]),
        // -Y
        ([0.0, -1.0, 0.0], [[-hx, -hy, -hz], [hx, -hy, -hz], [hx, -hy, hz], [-hx, -hy, hz]]),
    ];
    let mut positions = Vec::with_capacity(24);
    let mut normals = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    for (n, quad) in faces_def {
        let base = positions.len() as u32;
        for p in quad {
            positions.push(p);
            normals.push(n);
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    PartMesh {
        name: name.to_string(),
        positions,
        normals,
        colors: Vec::new(),
        indices,
        faces: Vec::new(),
        edges: Vec::new(),
        default_color: color,
        mass: MassProperties::default(),
    }
}

fn make_cylinder_mesh(name: &str, r: f32, h: f32, segs: usize, color: [f32; 4]) -> PartMesh {
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut indices = Vec::new();

    // 侧面
    let side_base = positions.len() as u32;
    for i in 0..segs {
        let a = std::f32::consts::TAU * (i as f32 / segs as f32);
        let (c, s) = (a.cos(), a.sin());
        positions.push([r * c, r * s, 0.0]);
        normals.push([c, s, 0.0]);
        positions.push([r * c, r * s, h]);
        normals.push([c, s, 0.0]);
    }
    for i in 0..segs {
        let next = (i + 1) % segs;
        let i0 = side_base + (i * 2) as u32;
        let i1 = side_base + (next * 2) as u32;
        indices.extend_from_slice(&[i0, i1, i1 + 1, i0, i1 + 1, i0 + 1]);
    }

    // 顶面 (+Z)
    let top_center = positions.len() as u32;
    positions.push([0.0, 0.0, h]);
    normals.push([0.0, 0.0, 1.0]);
    for i in 0..segs {
        let a = std::f32::consts::TAU * (i as f32 / segs as f32);
        positions.push([r * a.cos(), r * a.sin(), h]);
        normals.push([0.0, 0.0, 1.0]);
    }
    for i in 0..segs {
        let next = (i + 1) % segs;
        indices.extend_from_slice(&[top_center, top_center + 1 + i as u32, top_center + 1 + next as u32]);
    }

    // 底面 (-Z)
    let bot_center = positions.len() as u32;
    positions.push([0.0, 0.0, 0.0]);
    normals.push([0.0, 0.0, -1.0]);
    for i in 0..segs {
        let a = std::f32::consts::TAU * (i as f32 / segs as f32);
        positions.push([r * a.cos(), r * a.sin(), 0.0]);
        normals.push([0.0, 0.0, -1.0]);
    }
    for i in 0..segs {
        let next = (i + 1) % segs;
        indices.extend_from_slice(&[bot_center, bot_center + 1 + next as u32, bot_center + 1 + i as u32]);
    }

    PartMesh {
        name: name.to_string(),
        positions,
        normals,
        colors: Vec::new(),
        indices,
        faces: Vec::new(),
        edges: Vec::new(),
        default_color: color,
        mass: MassProperties::default(),
    }
}

fn make_hollow_cylinder_mesh(
    name: &str,
    r_out: f32,
    r_in: f32,
    h: f32,
    segs: usize,
    color: [f32; 4],
) -> PartMesh {
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut indices = Vec::new();

    // 外圆柱面
    let out_base = positions.len() as u32;
    for i in 0..segs {
        let a = std::f32::consts::TAU * (i as f32 / segs as f32);
        let (c, s) = (a.cos(), a.sin());
        positions.push([r_out * c, r_out * s, 0.0]);
        normals.push([c, s, 0.0]);
        positions.push([r_out * c, r_out * s, h]);
        normals.push([c, s, 0.0]);
    }
    for i in 0..segs {
        let next = (i + 1) % segs;
        let i0 = out_base + (i * 2) as u32;
        let i1 = out_base + (next * 2) as u32;
        indices.extend_from_slice(&[i0, i1, i1 + 1, i0, i1 + 1, i0 + 1]);
    }

    // 内孔圆柱面（法线朝向轴心）
    let in_base = positions.len() as u32;
    for i in 0..segs {
        let a = std::f32::consts::TAU * (i as f32 / segs as f32);
        let (c, s) = (a.cos(), a.sin());
        positions.push([r_in * c, r_in * s, 0.0]);
        normals.push([-c, -s, 0.0]);
        positions.push([r_in * c, r_in * s, h]);
        normals.push([-c, -s, 0.0]);
    }
    for i in 0..segs {
        let next = (i + 1) % segs;
        let i0 = in_base + (i * 2) as u32;
        let i1 = in_base + (next * 2) as u32;
        indices.extend_from_slice(&[i0, i1 + 1, i1, i0, i0 + 1, i1 + 1]);
    }

    // 顶环形端面 (+Z)
    let top_base = positions.len() as u32;
    for i in 0..segs {
        let a = std::f32::consts::TAU * (i as f32 / segs as f32);
        let (c, s) = (a.cos(), a.sin());
        positions.push([r_in * c, r_in * s, h]);
        normals.push([0.0, 0.0, 1.0]);
        positions.push([r_out * c, r_out * s, h]);
        normals.push([0.0, 0.0, 1.0]);
    }
    for i in 0..segs {
        let next = (i + 1) % segs;
        let i0 = top_base + (i * 2) as u32;
        let i1 = top_base + (next * 2) as u32;
        indices.extend_from_slice(&[i0, i0 + 1, i1 + 1, i0, i1 + 1, i1]);
    }

    // 底环形端面 (-Z)
    let bot_base = positions.len() as u32;
    for i in 0..segs {
        let a = std::f32::consts::TAU * (i as f32 / segs as f32);
        let (c, s) = (a.cos(), a.sin());
        positions.push([r_in * c, r_in * s, 0.0]);
        normals.push([0.0, 0.0, -1.0]);
        positions.push([r_out * c, r_out * s, 0.0]);
        normals.push([0.0, 0.0, -1.0]);
    }
    for i in 0..segs {
        let next = (i + 1) % segs;
        let i0 = bot_base + (i * 2) as u32;
        let i1 = bot_base + (next * 2) as u32;
        indices.extend_from_slice(&[i0, i1 + 1, i0 + 1, i0, i1, i1 + 1]);
    }

    PartMesh {
        name: name.to_string(),
        positions,
        normals,
        colors: Vec::new(),
        indices,
        faces: Vec::new(),
        edges: Vec::new(),
        default_color: color,
        mass: MassProperties::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bvh::{Ray, ScenePicker};
    use crate::measure::{inspect_single_hit, measure_pair_hits};
    use crate::scene::{AnalyticSurface, estimate_weight_grams};

    #[test]
    fn demo_assembly_volume_weight_and_cylinder_recognition() {
        let doc = create_demo_assembly();
        assert_eq!(doc.parts.len(), 5);
        // 底座法兰板 120×80×16 = 153,600 mm³
        let base_vol = doc.parts[0].mass.volume_mm3;
        assert!(
            (base_vol - 153_600.0).abs() < 10.0,
            "底座体积误差过大: {base_vol}"
        );
        assert!(doc.parts[0].mass.is_solid_volume);
        let weight_steel = estimate_weight_grams(base_vol, 7.85);
        assert!((weight_steel - 1205.76).abs() < 1.0);

        // 主轴承套筒应自动拟合出内孔 Ø32 (R=16) 与外径 Ø56 (R=28) 圆柱面
        let housing = &doc.parts[1];
        let cyl_radii: Vec<f64> = housing
            .faces
            .iter()
            .filter_map(|f| match f.surface {
                AnalyticSurface::Cylinder { radius, .. } => Some(radius),
                _ => None,
            })
            .collect();
        assert!(
            cyl_radii.iter().any(|&r| (r - 16.0).abs() < 0.25),
            "应自动识别内孔 R=16mm，实际识别: {cyl_radii:?}"
        );
        assert!(
            cyl_radii.iter().any(|&r| (r - 28.0).abs() < 0.25),
            "应自动识别外径 R=28mm，实际识别: {cyl_radii:?}"
        );
    }

    #[test]
    fn bvh_pick_and_parallel_plane_measurement() {
        let doc = create_demo_assembly();
        let picker = ScenePicker::build(&doc);

        // 从上方射向底座板顶面 (z=16) 与从下方射向底座板底面 (z=0)
        let hit_top = picker
            .pick(&doc, Ray::new(Vec3::new(40.0, 0.0, 100.0), Vec3::NEG_Z), 0.0, None, false)
            .expect("应命中底座顶面");
        let hit_bot = picker
            .pick(&doc, Ray::new(Vec3::new(40.0, 0.0, -100.0), Vec3::Z), 0.0, None, false)
            .expect("应命中底座底面");

        let info = inspect_single_hit(&doc, &hit_top, 0.0).unwrap();
        assert_eq!(info.surface_label, "平面");

        let m = measure_pair_hits(&doc, &hit_top, &hit_bot, 0.0);
        assert!(
            (m.point_distance_mm - 16.0).abs() < 1e-2,
            "板厚测距应为 16mm，实际 {:.3}",
            m.point_distance_mm
        );
        assert_eq!(m.relation_label.as_deref(), Some("平行面垂直间距"));
    }

    #[test]
    fn stl_ascii_roundtrip_and_step_lite_box() {
        let ascii_stl = b"solid tri
facet normal 0 0 1
  outer loop
    vertex 0 0 0
    vertex 10 0 0
    vertex 0 10 0
  endloop
endfacet
endsolid tri";
        let (pos, _, idx) = formats::stl::parse_stl_bytes(ascii_stl).unwrap();
        assert_eq!(pos.len(), 3);
        assert_eq!(idx.len(), 3);
    }

    #[test]
    fn step_lite_parses_planar_plate_and_multi_model_arrange() {
        let step_src = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('Zen3D test'),'2;1');
FILE_NAME('plate.step','2026-12-08',(''),(''),'','','');
FILE_SCHEMA(('AUTOMOTIVE_DESIGN'));
ENDSEC;
DATA;
#1 = CARTESIAN_POINT('',(0.,0.,0.));
#2 = CARTESIAN_POINT('',(50.,0.,0.));
#3 = CARTESIAN_POINT('',(50.,30.,0.));
#4 = CARTESIAN_POINT('',(0.,30.,0.));
#5 = DIRECTION('',(0.,0.,1.));
#6 = DIRECTION('',(1.,0.,0.));
#7 = AXIS2_PLACEMENT_3D('',#1,#5,#6);
#8 = PLANE('',#7);
#9 = VERTEX_POINT('',#1);
#10 = VERTEX_POINT('',#2);
#11 = VERTEX_POINT('',#3);
#12 = VERTEX_POINT('',#4);
#13 = VECTOR('',#6,1.);
#14 = LINE('',#1,#13);
#15 = EDGE_CURVE('',#9,#10,#14,.T.);
#16 = EDGE_CURVE('',#10,#11,#14,.T.);
#17 = EDGE_CURVE('',#11,#12,#14,.T.);
#18 = EDGE_CURVE('',#12,#9,#14,.T.);
#19 = ORIENTED_EDGE('',*,*,#15,.T.);
#20 = ORIENTED_EDGE('',*,*,#16,.T.);
#21 = ORIENTED_EDGE('',*,*,#17,.T.);
#22 = ORIENTED_EDGE('',*,*,#18,.T.);
#23 = EDGE_LOOP('',(#19,#20,#21,#22));
#24 = FACE_OUTER_BOUND('',#23,.T.);
#25 = ADVANCED_FACE('',(#24),#8,.T.);
#26 = OPEN_SHELL('',(#25));
#27 = SHELL_BASED_SURFACE_MODEL('Plate',(#26));
ENDSEC;
END-ISO-10303-21;
"#;
        let tmp = std::env::temp_dir().join("zen3d_step_lite_test.step");
        std::fs::write(&tmp, step_src).unwrap();
        let doc = formats::step_lite::load_step_lite(&tmp).expect("纯 Rust STEP 引擎应能解析平面板");
        assert_eq!(doc.backend, ParseBackend::PureRustStep);
        assert!(doc.total_triangles() >= 2);
        let sz = doc.bounds.size();
        assert!((sz.x - 50.0).abs() < 1e-2 && (sz.y - 30.0).abs() < 1e-2);

        // 验证多模型同台摆阵自动错开不重叠
        let mut a = create_demo_assembly();
        let w1 = a.bounds.max[0];
        let b = create_demo_assembly();
        a.append_arranged(b);
        assert!(a.bounds.max[0] > w1 + 100.0);
        assert_eq!(a.roots.len(), 2);
    }

    #[test]
    fn unit_correction_and_3d_diff_overlay() {
        let mut base = create_demo_assembly();
        let orig_x = base.bounds.size().x;
        // 切换英寸换算后包络长度应精确放大 25.4 倍
        base.correction.unit = crate::scene::UnitOverride::Inch;
        base.rebuild_transforms_and_bounds();
        assert!((base.bounds.size().x - orig_x * 25.4).abs() < 0.2);

        // 3D 叠合找不同：将演示装配体中的端面压盖上移 8mm 模拟改版
        let old_doc = create_demo_assembly();
        let mut new_doc = create_demo_assembly();
        new_doc.nodes[4].local_transform = Mat4::from_translation(Vec3::new(0.0, 0.0, 72.0));
        new_doc.rebuild_transforms_and_bounds();

        let (diff_doc, stats) =
            diff::compute_3d_diff(&old_doc, &new_doc, diff::DiffAlignMode::WorldOrigin, 0.2);
        assert!(stats.unchanged_tris > 400, "大部分零件应保持未变");
        assert!(stats.added_tris > 50, "应检出压盖上移新增凸起面");
        assert!(stats.removed_tris > 50, "应检出压盖原位削减面");
        assert!((stats.max_deviation_mm - 8.0).abs() < 1.0);
        assert_eq!(diff_doc.parts.len(), 3);
    }
}
