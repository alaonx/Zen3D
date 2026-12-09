use std::fs;
use std::path::Path;

use glam::{Mat4, Quat, Vec3};
use serde_json::Value;

use crate::geometry::{DEFAULT_CAD_COLOR, PART_PALETTE, finalize_part_mesh};
use crate::scene::{AssemblyNode, MassProperties, ParseBackend, PartMesh, SceneDocument};
use crate::{CoreError, CoreResult};

/// 零重型依赖 glTF 2.0 / GLB 解析器（直接复用 serde_json + 二进制 buffer 切片）
pub fn load_gltf(path: &Path) -> CoreResult<SceneDocument> {
    let raw = fs::read(path)?;
    let title = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "glTF 模型".to_string());

    let (json, embedded_bin): (Value, Option<Vec<u8>>) =
        if raw.len() >= 12 && &raw[0..4] == b"glTF" {
            parse_glb(&raw)?
        } else {
            let v: Value = serde_json::from_slice(&raw)
                .map_err(|e| CoreError::Parse(format!("glTF JSON 解析失败: {e}")))?;
            (v, None)
        };

    // 加载全部 buffer
    let mut buffers: Vec<Vec<u8>> = Vec::new();
    if let Some(arr) = json.get("buffers").and_then(Value::as_array) {
        for (idx, b) in arr.iter().enumerate() {
            if let Some(uri) = b.get("uri").and_then(Value::as_str) {
                if let Some(b64) = uri.split(";base64,").nth(1) {
                    buffers.push(decode_base64(b64));
                } else if let Some(dir) = path.parent() {
                    buffers.push(fs::read(dir.join(uri)).unwrap_or_default());
                } else {
                    buffers.push(Vec::new());
                }
            } else if idx == 0 {
                buffers.push(embedded_bin.clone().unwrap_or_default());
            } else {
                buffers.push(Vec::new());
            }
        }
    } else if let Some(bin) = embedded_bin {
        buffers.push(bin);
    }

    let buffer_views = json
        .get("bufferViews")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let accessors = json
        .get("accessors")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let materials = json
        .get("materials")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let meshes = json
        .get("meshes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let gltf_nodes = json
        .get("nodes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    // 预解析每个 mesh 为一个或多个 PartMesh
    let mut mesh_to_parts: Vec<Vec<usize>> = Vec::with_capacity(meshes.len());
    let mut parts_out: Vec<PartMesh> = Vec::new();

    for (m_idx, mesh) in meshes.iter().enumerate() {
        let m_name = mesh
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Mesh")
            .to_string();
        let mut prim_parts = Vec::new();
        if let Some(prims) = mesh.get("primitives").and_then(Value::as_array) {
            for (p_idx, prim) in prims.iter().enumerate() {
                let mode = prim.get("mode").and_then(Value::as_u64).unwrap_or(4);
                if mode != 4 {
                    continue; // 仅解析 TRIANGLES
                }
                let Some(pos_acc) = prim
                    .get("attributes")
                    .and_then(|a| a.get("POSITION"))
                    .and_then(Value::as_u64)
                else {
                    continue;
                };
                let positions =
                    read_vec3_accessor(&accessors, &buffer_views, &buffers, pos_acc as usize);
                if positions.is_empty() {
                    continue;
                }
                let normals = prim
                    .get("attributes")
                    .and_then(|a| a.get("NORMAL"))
                    .and_then(Value::as_u64)
                    .map(|ni| read_vec3_accessor(&accessors, &buffer_views, &buffers, ni as usize))
                    .unwrap_or_default();
                let indices = if let Some(idx_acc) = prim.get("indices").and_then(Value::as_u64) {
                    read_index_accessor(&accessors, &buffer_views, &buffers, idx_acc as usize)
                } else {
                    (0..positions.len() as u32).collect()
                };
                if indices.len() < 3 {
                    continue;
                }
                let color = prim
                    .get("material")
                    .and_then(Value::as_u64)
                    .and_then(|mi| materials.get(mi as usize))
                    .and_then(|m| m.get("pbrMetallicRoughness"))
                    .and_then(|pbr| pbr.get("baseColorFactor"))
                    .and_then(Value::as_array)
                    .filter(|a| a.len() >= 3)
                    .map(|a| {
                        [
                            a[0].as_f64().unwrap_or(0.76) as f32,
                            a[1].as_f64().unwrap_or(0.79) as f32,
                            a[2].as_f64().unwrap_or(0.84) as f32,
                            a.get(3).and_then(Value::as_f64).unwrap_or(1.0) as f32,
                        ]
                    })
                    .unwrap_or_else(|| {
                        if meshes.len() > 1 {
                            PART_PALETTE[(m_idx + p_idx) % PART_PALETTE.len()]
                        } else {
                            DEFAULT_CAD_COLOR
                        }
                    });

                let pname = if prims.len() > 1 {
                    format!("{m_name}_{}", p_idx + 1)
                } else {
                    m_name.clone()
                };
                let mut part = PartMesh {
                    name: pname,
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
                prim_parts.push(parts_out.len());
                parts_out.push(part);
            }
        }
        mesh_to_parts.push(prim_parts);
    }

    if parts_out.is_empty() {
        return Err(CoreError::Parse("glTF/GLB 中未找到可渲染三角形网格".into()));
    }

    // glTF 规范为 Y-Up，转换为 Zen3D 默认 Z-Up（绕 X 轴旋转 +90°）
    let yup_to_zup = Mat4::from_rotation_x(std::f32::consts::FRAC_PI_2);
    let mut nodes = vec![AssemblyNode {
        id: 0,
        name: title.clone(),
        parent: None,
        children: Vec::new(),
        local_transform: yup_to_zup,
        world_transform: Mat4::IDENTITY,
        part_index: None,
        explode_vector: Vec3::ZERO,
        visible: true,
        opacity: 1.0,
        source_path: Some(path.to_path_buf()),
    }];

    // 找到场景根节点
    let scene_idx = json.get("scene").and_then(Value::as_u64).unwrap_or(0) as usize;
    let scene_roots: Vec<usize> = json
        .get("scenes")
        .and_then(Value::as_array)
        .and_then(|s| s.get(scene_idx))
        .and_then(|s| s.get("nodes"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_u64)
                .map(|v| v as usize)
                .collect()
        })
        .unwrap_or_else(|| (0..gltf_nodes.len()).collect());

    fn build_gltf_node(
        g_idx: usize,
        parent_id: usize,
        gltf_nodes: &[Value],
        mesh_to_parts: &[Vec<usize>],
        nodes: &mut Vec<AssemblyNode>,
        depth: usize,
    ) {
        if depth > 32 {
            return;
        }
        let Some(gn) = gltf_nodes.get(g_idx) else {
            return;
        };
        let name = gn
            .get("name")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("节点 #{g_idx}"));
        let local = parse_gltf_node_matrix(gn);
        let mesh_parts = gn
            .get("mesh")
            .and_then(Value::as_u64)
            .and_then(|mi| mesh_to_parts.get(mi as usize));

        let nid = nodes.len();
        let direct_part = mesh_parts.and_then(|v| (v.len() == 1).then(|| v[0]));
        nodes.push(AssemblyNode {
            id: nid,
            name: name.clone(),
            parent: Some(parent_id),
            children: Vec::new(),
            local_transform: local,
            world_transform: Mat4::IDENTITY,
            part_index: direct_part,
            explode_vector: Vec3::ZERO,
            visible: true,
            opacity: 1.0,
            source_path: None,
        });
        nodes[parent_id].children.push(nid);

        if let Some(plist) = mesh_parts {
            if plist.len() > 1 {
                for (i, &pidx) in plist.iter().enumerate() {
                    let cid = nodes.len();
                    nodes.push(AssemblyNode {
                        id: cid,
                        name: format!("{name}_{}", i + 1),
                        parent: Some(nid),
                        children: Vec::new(),
                        local_transform: Mat4::IDENTITY,
                        world_transform: Mat4::IDENTITY,
                        part_index: Some(pidx),
                        explode_vector: Vec3::ZERO,
                        visible: true,
                        opacity: 1.0,
                        source_path: None,
                    });
                    nodes[nid].children.push(cid);
                }
            }
        }

        if let Some(children) = gn.get("children").and_then(Value::as_array) {
            for c in children {
                if let Some(ci) = c.as_u64() {
                    build_gltf_node(ci as usize, nid, gltf_nodes, mesh_to_parts, nodes, depth + 1);
                }
            }
        }
    }

    if !scene_roots.is_empty() && !gltf_nodes.is_empty() {
        for r in scene_roots {
            build_gltf_node(r, 0, &gltf_nodes, &mesh_to_parts, &mut nodes, 0);
        }
    } else {
        for pidx in 0..parts_out.len() {
            let cid = nodes.len();
            nodes.push(AssemblyNode {
                id: cid,
                name: parts_out[pidx].name.clone(),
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
            nodes[0].children.push(cid);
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

fn parse_glb(raw: &[u8]) -> CoreResult<(Value, Option<Vec<u8>>)> {
    let mut off = 12usize;
    let mut json_val = None;
    let mut bin_data = None;
    while off + 8 <= raw.len() {
        let chunk_len =
            u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]) as usize;
        let chunk_type = u32::from_le_bytes([raw[off + 4], raw[off + 5], raw[off + 6], raw[off + 7]]);
        off += 8;
        let end = off.saturating_add(chunk_len).min(raw.len());
        let slice = &raw[off..end];
        if chunk_type == 0x4E4F534A {
            json_val = Some(
                serde_json::from_slice(slice)
                    .map_err(|e| CoreError::Parse(format!("GLB JSON 块解析失败: {e}")))?,
            );
        } else if chunk_type == 0x004E4942 {
            bin_data = Some(slice.to_vec());
        }
        off = end;
    }
    let json = json_val.ok_or_else(|| CoreError::Parse("GLB 缺少 JSON 块".into()))?;
    Ok((json, bin_data))
}

fn parse_gltf_node_matrix(node: &Value) -> Mat4 {
    if let Some(m) = node.get("matrix").and_then(Value::as_array) {
        if m.len() == 16 {
            let mut cols = [0.0f32; 16];
            for (i, v) in m.iter().enumerate() {
                cols[i] = v.as_f64().unwrap_or(0.0) as f32;
            }
            return Mat4::from_cols_array(&cols);
        }
    }
    let t = node
        .get("translation")
        .and_then(Value::as_array)
        .filter(|a| a.len() == 3)
        .map(|a| {
            Vec3::new(
                a[0].as_f64().unwrap_or(0.0) as f32,
                a[1].as_f64().unwrap_or(0.0) as f32,
                a[2].as_f64().unwrap_or(0.0) as f32,
            )
        })
        .unwrap_or(Vec3::ZERO);
    let r = node
        .get("rotation")
        .and_then(Value::as_array)
        .filter(|a| a.len() == 4)
        .map(|a| {
            Quat::from_xyzw(
                a[0].as_f64().unwrap_or(0.0) as f32,
                a[1].as_f64().unwrap_or(0.0) as f32,
                a[2].as_f64().unwrap_or(0.0) as f32,
                a[3].as_f64().unwrap_or(1.0) as f32,
            )
            .normalize()
        })
        .unwrap_or(Quat::IDENTITY);
    let s = node
        .get("scale")
        .and_then(Value::as_array)
        .filter(|a| a.len() == 3)
        .map(|a| {
            Vec3::new(
                a[0].as_f64().unwrap_or(1.0) as f32,
                a[1].as_f64().unwrap_or(1.0) as f32,
                a[2].as_f64().unwrap_or(1.0) as f32,
            )
        })
        .unwrap_or(Vec3::ONE);
    Mat4::from_scale_rotation_translation(s, r, t)
}

fn read_vec3_accessor(
    accessors: &[Value],
    views: &[Value],
    buffers: &[Vec<u8>],
    acc_idx: usize,
) -> Vec<[f32; 3]> {
    let Some(acc) = accessors.get(acc_idx) else {
        return Vec::new();
    };
    let Some(bv_idx) = acc.get("bufferView").and_then(Value::as_u64) else {
        return Vec::new();
    };
    let Some(bv) = views.get(bv_idx as usize) else {
        return Vec::new();
    };
    let buf_idx = bv.get("buffer").and_then(Value::as_u64).unwrap_or(0) as usize;
    let Some(buf) = buffers.get(buf_idx) else {
        return Vec::new();
    };
    let count = acc.get("count").and_then(Value::as_u64).unwrap_or(0) as usize;
    let bv_off = bv.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let acc_off = acc.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let stride = bv.get("byteStride").and_then(Value::as_u64).unwrap_or(12) as usize;

    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let o = bv_off + acc_off + i * stride;
        if o + 12 > buf.len() {
            break;
        }
        let x = f32::from_le_bytes([buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]);
        let y = f32::from_le_bytes([buf[o + 4], buf[o + 5], buf[o + 6], buf[o + 7]]);
        let z = f32::from_le_bytes([buf[o + 8], buf[o + 9], buf[o + 10], buf[o + 11]]);
        out.push([x, y, z]);
    }
    out
}

fn read_index_accessor(
    accessors: &[Value],
    views: &[Value],
    buffers: &[Vec<u8>],
    acc_idx: usize,
) -> Vec<u32> {
    let Some(acc) = accessors.get(acc_idx) else {
        return Vec::new();
    };
    let Some(bv_idx) = acc.get("bufferView").and_then(Value::as_u64) else {
        return Vec::new();
    };
    let Some(bv) = views.get(bv_idx as usize) else {
        return Vec::new();
    };
    let buf_idx = bv.get("buffer").and_then(Value::as_u64).unwrap_or(0) as usize;
    let Some(buf) = buffers.get(buf_idx) else {
        return Vec::new();
    };
    let count = acc.get("count").and_then(Value::as_u64).unwrap_or(0) as usize;
    let comp_ty = acc.get("componentType").and_then(Value::as_u64).unwrap_or(5125);
    let comp_sz = match comp_ty {
        5121 => 1usize, // UNSIGNED_BYTE
        5123 => 2usize, // UNSIGNED_SHORT
        _ => 4usize,    // UNSIGNED_INT
    };
    let bv_off = bv.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let acc_off = acc.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let stride = bv
        .get("byteStride")
        .and_then(Value::as_u64)
        .unwrap_or(comp_sz as u64) as usize;

    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let o = bv_off + acc_off + i * stride;
        if o + comp_sz > buf.len() {
            break;
        }
        let val = match comp_ty {
            5121 => buf[o] as u32,
            5123 => u16::from_le_bytes([buf[o], buf[o + 1]]) as u32,
            _ => u32::from_le_bytes([buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]),
        };
        out.push(val);
    }
    out
}

fn decode_base64(input: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in input.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        buf = (buf << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    out
}
