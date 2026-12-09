use std::fs;
use std::path::Path;

use glam::Mat4;

use crate::geometry::{DEFAULT_CAD_COLOR, finalize_part_mesh};
use crate::scene::{AssemblyNode, MassProperties, ParseBackend, PartMesh, SceneDocument};
use crate::{CoreError, CoreResult};

/// 加载 Binary 或 ASCII STL 文件
pub fn load_stl(path: &Path) -> CoreResult<SceneDocument> {
    let data = fs::read(path)?;
    let title = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "STL 模型".to_string());

    let (positions, normals, indices) = parse_stl_bytes(&data)?;
    if indices.is_empty() {
        return Err(CoreError::Parse("STL 文件不包含有效三角形".to_string()));
    }

    let mut part = PartMesh {
        name: title.clone(),
        positions,
        normals,
        colors: Vec::new(),
        indices,
        faces: Vec::new(),
        edges: Vec::new(),
        default_color: DEFAULT_CAD_COLOR,
        mass: MassProperties::default(),
    };
    finalize_part_mesh(&mut part, 28.0);

    let mut doc = SceneDocument {
        title: title.clone(),
        source_path: Some(path.to_path_buf()),
        backend: ParseBackend::PureRustMesh,
        warnings: Vec::new(),
        nodes: vec![AssemblyNode {
            id: 0,
            name: title,
            parent: None,
            children: Vec::new(),
            local_transform: Mat4::IDENTITY,
            world_transform: Mat4::IDENTITY,
            part_index: Some(0),
            explode_vector: glam::Vec3::ZERO,
            visible: true,
            opacity: 1.0,
            source_path: Some(path.to_path_buf()),
        }],
        roots: vec![0],
        parts: vec![part],
        bounds: Default::default(),
        correction: Default::default(),
    };
    doc.rebuild_transforms_and_bounds();
    Ok(doc)
}

pub fn parse_stl_bytes(data: &[u8]) -> CoreResult<(Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<u32>)> {
    if data.len() < 15 {
        return Err(CoreError::Parse("STL 数据长度过短".to_string()));
    }

    // 精确判断 Binary vs ASCII：即使头部以 "solid" 开头，只要文件长度与 Binary 声明的三角形数完全吻合即为 Binary STL
    let is_binary = if data.len() >= 84 {
        let tri_count = u32::from_le_bytes([data[80], data[81], data[82], data[83]]) as usize;
        let expected_len = 84usize.saturating_add(tri_count.saturating_mul(50));
        if expected_len == data.len() && tri_count > 0 {
            true
        } else {
            !looks_like_ascii_stl(data)
        }
    } else {
        false
    };

    if is_binary {
        parse_binary_stl(data)
    } else {
        parse_ascii_stl(data)
    }
}

fn looks_like_ascii_stl(data: &[u8]) -> bool {
    let head_len = data.len().min(512);
    let head = &data[..head_len];
    if head.contains(&0) {
        return false;
    }
    let text = String::from_utf8_lossy(head);
    let trimmed = text.trim_start();
    trimmed.starts_with("solid") && (trimmed.contains("facet") || trimmed.contains("endsolid"))
}

fn parse_binary_stl(data: &[u8]) -> CoreResult<(Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<u32>)> {
    if data.len() < 84 {
        return Err(CoreError::Parse("Binary STL 头部损坏".to_string()));
    }
    let tri_count = u32::from_le_bytes([data[80], data[81], data[82], data[83]]) as usize;
    let max_possible = (data.len() - 84) / 50;
    let count = tri_count.min(max_possible);
    if count == 0 {
        return Err(CoreError::Parse("Binary STL 三角形数为 0".to_string()));
    }

    let mut positions = Vec::with_capacity(count * 3);
    let mut normals = Vec::with_capacity(count * 3);
    let mut indices = Vec::with_capacity(count * 3);

    for t in 0..count {
        let off = 84 + t * 50;
        let read_f32 = |o: usize| -> f32 {
            f32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]])
        };
        let nx = read_f32(off);
        let ny = read_f32(off + 4);
        let nz = read_f32(off + 8);
        let v0 = [read_f32(off + 12), read_f32(off + 16), read_f32(off + 20)];
        let v1 = [read_f32(off + 24), read_f32(off + 28), read_f32(off + 32)];
        let v2 = [read_f32(off + 36), read_f32(off + 40), read_f32(off + 44)];

        let n_raw = glam::Vec3::new(nx, ny, nz);
        let n = if n_raw.length_squared() > 1e-8 && n_raw.is_finite() {
            n_raw.normalize()
        } else {
            let p0 = glam::Vec3::from_array(v0);
            let p1 = glam::Vec3::from_array(v1);
            let p2 = glam::Vec3::from_array(v2);
            (p1 - p0).cross(p2 - p0).normalize_or_zero()
        };
        let n_arr = if n.length_squared() > 0.5 {
            n.to_array()
        } else {
            [0.0, 0.0, 1.0]
        };

        let base = positions.len() as u32;
        positions.push(v0);
        positions.push(v1);
        positions.push(v2);
        normals.push(n_arr);
        normals.push(n_arr);
        normals.push(n_arr);
        indices.push(base);
        indices.push(base + 1);
        indices.push(base + 2);
    }

    Ok((positions, normals, indices))
}

fn parse_ascii_stl(data: &[u8]) -> CoreResult<(Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<u32>)> {
    let text = String::from_utf8_lossy(data);
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut indices = Vec::new();

    let mut cur_n = [0.0_f32, 0.0, 1.0];
    let mut verts: Vec<[f32; 3]> = Vec::with_capacity(4);

    for line in text.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("facet normal") {
            let mut it = rest.split_whitespace();
            if let (Some(x), Some(y), Some(z)) = (it.next(), it.next(), it.next()) {
                if let (Ok(nx), Ok(ny), Ok(nz)) = (x.parse::<f32>(), y.parse::<f32>(), z.parse::<f32>()) {
                    let v = glam::Vec3::new(nx, ny, nz).normalize_or_zero();
                    cur_n = if v.length_squared() > 0.5 { v.to_array() } else { [0.0, 0.0, 1.0] };
                }
            }
            verts.clear();
        } else if let Some(rest) = l.strip_prefix("vertex") {
            let mut it = rest.split_whitespace();
            if let (Some(x), Some(y), Some(z)) = (it.next(), it.next(), it.next()) {
                if let (Ok(vx), Ok(vy), Ok(vz)) = (x.parse::<f32>(), y.parse::<f32>(), z.parse::<f32>()) {
                    verts.push([vx, vy, vz]);
                }
            }
        } else if l.starts_with("endfacet") && verts.len() >= 3 {
            let p0 = glam::Vec3::from_array(verts[0]);
            let p1 = glam::Vec3::from_array(verts[1]);
            let p2 = glam::Vec3::from_array(verts[2]);
            let geom_n = (p1 - p0).cross(p2 - p0).normalize_or_zero();
            let n = if glam::Vec3::from_array(cur_n).length_squared() > 0.5 {
                cur_n
            } else if geom_n.length_squared() > 0.5 {
                geom_n.to_array()
            } else {
                [0.0, 0.0, 1.0]
            };
            for k in 1..(verts.len() - 1) {
                let base = positions.len() as u32;
                positions.push(verts[0]);
                positions.push(verts[k]);
                positions.push(verts[k + 1]);
                normals.push(n);
                normals.push(n);
                normals.push(n);
                indices.push(base);
                indices.push(base + 1);
                indices.push(base + 2);
            }
            verts.clear();
        }
    }

    Ok((positions, normals, indices))
}
