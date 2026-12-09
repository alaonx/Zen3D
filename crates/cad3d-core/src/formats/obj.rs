use std::collections::HashMap;
use std::fs;
use std::path::Path;

use glam::Mat4;

use crate::geometry::{DEFAULT_CAD_COLOR, PART_PALETTE, finalize_part_mesh};
use crate::scene::{AssemblyNode, MassProperties, ParseBackend, PartMesh, SceneDocument};
use crate::{CoreError, CoreResult};

/// 加载 Wavefront OBJ 文件（自动读取同目录 .mtl 颜色，按 o / g 分组构建装配树）
pub fn load_obj(path: &Path) -> CoreResult<SceneDocument> {
    let text = fs::read_to_string(path)?;
    let title = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "OBJ 模型".to_string());

    let mut global_pos: Vec<[f32; 3]> = Vec::new();
    let mut global_nrm: Vec<[f32; 3]> = Vec::new();
    let mut mtl_colors: HashMap<String, [f32; 4]> = HashMap::new();

    struct GroupBuilder {
        name: String,
        color: Option<[f32; 4]>,
        positions: Vec<[f32; 3]>,
        normals: Vec<[f32; 3]>,
        indices: Vec<u32>,
    }

    let mut groups: Vec<GroupBuilder> = Vec::new();
    let mut current_group: usize = 0;
    let mut current_color: Option<[f32; 4]> = None;

    let ensure_group = |groups: &mut Vec<GroupBuilder>, name: &str, color: Option<[f32; 4]>| -> usize {
        if let Some(pos) = groups.iter().position(|g| g.name == name) {
            return pos;
        }
        groups.push(GroupBuilder {
            name: name.to_string(),
            color,
            positions: Vec::new(),
            normals: Vec::new(),
            indices: Vec::new(),
        });
        groups.len() - 1
    };

    for raw_line in text.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(cmd) = parts.next() else { continue };

        match cmd {
            "mtllib" => {
                let mtl_rel = line[cmd.len()..].trim();
                if let Some(dir) = path.parent() {
                    let mtl_path = dir.join(mtl_rel);
                    if let Ok(mtl_text) = fs::read_to_string(&mtl_path) {
                        parse_mtl(&mtl_text, &mut mtl_colors);
                    }
                }
            }
            "usemtl" => {
                let mname = line[cmd.len()..].trim();
                current_color = mtl_colors.get(mname).copied();
                if let Some(g) = groups.get_mut(current_group) {
                    if g.color.is_none() {
                        g.color = current_color;
                    }
                }
            }
            "o" | "g" => {
                let gname = line[cmd.len()..].trim();
                let name = if gname.is_empty() { "零件" } else { gname };
                current_group = ensure_group(&mut groups, name, current_color);
            }
            "v" => {
                if let (Some(x), Some(y), Some(z)) = (parts.next(), parts.next(), parts.next()) {
                    if let (Ok(vx), Ok(vy), Ok(vz)) =
                        (x.parse::<f32>(), y.parse::<f32>(), z.parse::<f32>())
                    {
                        global_pos.push([vx, vy, vz]);
                    }
                }
            }
            "vn" => {
                if let (Some(x), Some(y), Some(z)) = (parts.next(), parts.next(), parts.next()) {
                    if let (Ok(nx), Ok(ny), Ok(nz)) =
                        (x.parse::<f32>(), y.parse::<f32>(), z.parse::<f32>())
                    {
                        global_nrm.push([nx, ny, nz]);
                    }
                }
            }
            "f" => {
                if groups.is_empty() {
                    current_group = ensure_group(&mut groups, &title, current_color);
                }
                let mut face_verts: Vec<([f32; 3], Option<[f32; 3]>)> = Vec::with_capacity(4);
                for tok in parts {
                    let mut comps = tok.split('/');
                    let v_str = comps.next().unwrap_or("");
                    let _vt = comps.next();
                    let vn_str = comps.next().unwrap_or("");
                    if let Some(vi) = resolve_obj_index(v_str, global_pos.len()) {
                        let vn = resolve_obj_index(vn_str, global_nrm.len()).map(|i| global_nrm[i]);
                        face_verts.push((global_pos[vi], vn));
                    }
                }
                if face_verts.len() < 3 {
                    continue;
                }
                let g = &mut groups[current_group];
                if g.color.is_none() && current_color.is_some() {
                    g.color = current_color;
                }
                // 计算几何面法线作为兜底
                let p0 = glam::Vec3::from_array(face_verts[0].0);
                let p1 = glam::Vec3::from_array(face_verts[1].0);
                let p2 = glam::Vec3::from_array(face_verts[2].0);
                let fallback_n = (p1 - p0).cross(p2 - p0).normalize_or_zero();
                let fn_arr = if fallback_n.length_squared() > 0.5 {
                    fallback_n.to_array()
                } else {
                    [0.0, 0.0, 1.0]
                };

                for k in 1..(face_verts.len() - 1) {
                    let base = g.positions.len() as u32;
                    for &(pos, vn) in &[face_verts[0], face_verts[k], face_verts[k + 1]] {
                        g.positions.push(pos);
                        g.normals.push(vn.unwrap_or(fn_arr));
                    }
                    g.indices.push(base);
                    g.indices.push(base + 1);
                    g.indices.push(base + 2);
                }
            }
            _ => {}
        }
    }

    let valid_groups: Vec<GroupBuilder> = groups
        .into_iter()
        .filter(|g| g.indices.len() >= 3)
        .collect();
    if valid_groups.is_empty() {
        return Err(CoreError::Parse("OBJ 文件不包含有效面片".to_string()));
    }

    let mut nodes = Vec::new();
    let mut parts_out = Vec::new();

    if valid_groups.len() == 1 {
        let g = valid_groups.into_iter().next().unwrap();
        let mut part = PartMesh {
            name: g.name.clone(),
            positions: g.positions,
            normals: g.normals,
            colors: Vec::new(),
            indices: g.indices,
            faces: Vec::new(),
            edges: Vec::new(),
            default_color: g.color.unwrap_or(DEFAULT_CAD_COLOR),
            mass: MassProperties::default(),
        };
        finalize_part_mesh(&mut part, 28.0);
        parts_out.push(part);
        nodes.push(AssemblyNode {
            id: 0,
            name: title.clone(),
            parent: None,
            children: Vec::new(),
            local_transform: Mat4::IDENTITY,
            world_transform: Mat4::IDENTITY,
            part_index: Some(0),
            explode_vector: glam::Vec3::ZERO,
            visible: true,
            opacity: 1.0,
            source_path: Some(path.to_path_buf()),
        });
    } else {
        // 多分组构建装配根 + 子零件
        let child_ids: Vec<usize> = (1..=valid_groups.len()).collect();
        nodes.push(AssemblyNode {
            id: 0,
            name: title.clone(),
            parent: None,
            children: child_ids,
            local_transform: Mat4::IDENTITY,
            world_transform: Mat4::IDENTITY,
            part_index: None,
            explode_vector: glam::Vec3::ZERO,
            visible: true,
            opacity: 1.0,
            source_path: Some(path.to_path_buf()),
        });
        for (idx, g) in valid_groups.into_iter().enumerate() {
            let color = g
                .color
                .unwrap_or(PART_PALETTE[idx % PART_PALETTE.len()]);
            let mut part = PartMesh {
                name: g.name.clone(),
                positions: g.positions,
                normals: g.normals,
                colors: Vec::new(),
                indices: g.indices,
                faces: Vec::new(),
                edges: Vec::new(),
                default_color: color,
                mass: MassProperties::default(),
            };
            finalize_part_mesh(&mut part, 28.0);
            parts_out.push(part);
            nodes.push(AssemblyNode {
                id: idx + 1,
                name: g.name,
                parent: Some(0),
                children: Vec::new(),
                local_transform: Mat4::IDENTITY,
                world_transform: Mat4::IDENTITY,
                part_index: Some(idx),
                explode_vector: glam::Vec3::ZERO,
                visible: true,
                opacity: 1.0,
                source_path: None,
            });
        }
    }

    let mut doc = SceneDocument {
        title,
        source_path: Some(path.to_path_buf()),
        backend: ParseBackend::PureRustMesh,
        warnings: Vec::new(),
        nodes,
        roots: vec![0],
        parts: parts_out,
        bounds: Default::default(),
        correction: Default::default(),
    };
    doc.rebuild_transforms_and_bounds();
    Ok(doc)
}

fn resolve_obj_index(s: &str, len: usize) -> Option<usize> {
    if s.is_empty() {
        return None;
    }
    let idx: isize = s.parse().ok()?;
    if idx > 0 {
        let u = (idx - 1) as usize;
        (u < len).then_some(u)
    } else if idx < 0 {
        let u = (len as isize + idx) as isize;
        (u >= 0 && (u as usize) < len).then_some(u as usize)
    } else {
        None
    }
}

fn parse_mtl(text: &str, out: &mut HashMap<String, [f32; 4]>) {
    let mut cur_name: Option<String> = None;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        let mut it = line.split_whitespace();
        match it.next() {
            Some("newmtl") => {
                cur_name = Some(line["newmtl".len()..].trim().to_string());
            }
            Some("Kd") => {
                if let (Some(name), Some(r), Some(g), Some(b)) =
                    (cur_name.as_ref(), it.next(), it.next(), it.next())
                {
                    if let (Ok(rf), Ok(gf), Ok(bf)) =
                        (r.parse::<f32>(), g.parse::<f32>(), b.parse::<f32>())
                    {
                        out.insert(name.clone(), [rf.clamp(0.0, 1.0), gf.clamp(0.0, 1.0), bf.clamp(0.0, 1.0), 1.0]);
                    }
                }
            }
            _ => {}
        }
    }
}
