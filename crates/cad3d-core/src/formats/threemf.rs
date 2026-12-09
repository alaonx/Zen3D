use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::Path;

use flate2::read::DeflateDecoder;
use glam::{Mat4, Vec4};
use quick_xml::Reader;
use quick_xml::events::Event;

use crate::geometry::{DEFAULT_CAD_COLOR, PART_PALETTE, finalize_part_mesh};
use crate::scene::{AssemblyNode, MassProperties, ParseBackend, PartMesh, SceneDocument};
use crate::{CoreError, CoreResult};

/// 极简零外部 ZIP crate 读取器：直接解析 ZIP 中央目录并用 flate2 解压 3MF 内的 .model XML
fn read_zip_entries(data: &[u8]) -> CoreResult<HashMap<String, Vec<u8>>> {
    // 从末尾定位 End of Central Directory (0x06054b50)
    if data.len() < 22 {
        return Err(CoreError::Parse("3MF ZIP 数据无效".into()));
    }
    let search_start = data.len().saturating_sub(65557);
    let mut eocd = None;
    for i in (search_start..=data.len() - 22).rev() {
        if &data[i..i + 4] == b"PK\x05\x06" {
            eocd = Some(i);
            break;
        }
    }
    let eocd = eocd.ok_or_else(|| CoreError::Parse("未找到 3MF ZIP 中央目录".into()))?;
    let entry_count = u16::from_le_bytes([data[eocd + 10], data[eocd + 11]]) as usize;
    let cd_offset = u32::from_le_bytes([
        data[eocd + 16],
        data[eocd + 17],
        data[eocd + 18],
        data[eocd + 19],
    ]) as usize;

    let mut out = HashMap::new();
    let mut pos = cd_offset;
    for _ in 0..entry_count {
        if pos + 46 > data.len() || &data[pos..pos + 4] != b"PK\x01\x02" {
            break;
        }
        let method = u16::from_le_bytes([data[pos + 10], data[pos + 11]]);
        let comp_size = u32::from_le_bytes([
            data[pos + 20],
            data[pos + 21],
            data[pos + 22],
            data[pos + 23],
        ]) as usize;
        let name_len = u16::from_le_bytes([data[pos + 28], data[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([data[pos + 30], data[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([data[pos + 32], data[pos + 33]]) as usize;
        let local_off = u32::from_le_bytes([
            data[pos + 42],
            data[pos + 43],
            data[pos + 44],
            data[pos + 45],
        ]) as usize;

        if pos + 46 + name_len > data.len() {
            break;
        }
        let name = String::from_utf8_lossy(&data[pos + 46..pos + 46 + name_len]).to_string();
        pos += 46 + name_len + extra_len + comment_len;

        if !name.to_ascii_lowercase().ends_with(".model") {
            continue;
        }
        if local_off + 30 > data.len() || &data[local_off..local_off + 4] != b"PK\x03\x04" {
            continue;
        }
        let l_name_len = u16::from_le_bytes([data[local_off + 26], data[local_off + 27]]) as usize;
        let l_extra_len = u16::from_le_bytes([data[local_off + 28], data[local_off + 29]]) as usize;
        let payload_start = local_off + 30 + l_name_len + l_extra_len;
        let payload_end = payload_start.saturating_add(comp_size).min(data.len());
        let raw = &data[payload_start..payload_end];

        let decoded = match method {
            0 => raw.to_vec(),
            8 => {
                let mut dec = DeflateDecoder::new(raw);
                let mut buf = Vec::new();
                dec.read_to_end(&mut buf)?;
                buf
            }
            _ => continue,
        };
        out.insert(name, decoded);
    }

    Ok(out)
}

struct ObjectDef {
    id: u32,
    name: String,
    positions: Vec<[f32; 3]>,
    indices: Vec<u32>,
    components: Vec<(u32, Mat4)>,
    color: Option<[f32; 4]>,
}

/// 加载 3MF 工业制造格式（含单位自动换算 mm、多组件装配变换矩阵与基础材质色）
pub fn load_3mf(path: &Path) -> CoreResult<SceneDocument> {
    let data = fs::read(path)?;
    let title = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "3MF 模型".to_string());

    let entries = read_zip_entries(&data)?;
    let main_xml = entries
        .iter()
        .find(|(k, _)| k.to_ascii_lowercase().ends_with("3dmodel.model"))
        .or_else(|| entries.iter().next())
        .map(|(_, v)| v)
        .ok_or_else(|| CoreError::Parse("3MF 包中未找到 3D 模型 XML".into()))?;

    let mut reader = Reader::from_reader(main_xml.as_slice());
    reader.config_mut().trim_text(true);

    let mut unit_scale = 1.0_f32;
    let mut objects: HashMap<u32, ObjectDef> = HashMap::new();
    let mut build_items: Vec<(u32, Mat4)> = Vec::new();
    let mut base_materials: HashMap<u32, Vec<[f32; 4]>> = HashMap::new();

    let mut cur_obj: Option<ObjectDef> = None;
    let mut cur_mat_id: Option<u32> = None;
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                let local_name_bytes = e.local_name();
                let tag = String::from_utf8_lossy(local_name_bytes.as_ref()).to_ascii_lowercase();
                match tag.as_str() {
                    "model" => {
                        for attr in e.attributes().flatten() {
                            if attr.key.local_name().as_ref() == b"unit" {
                                let u = String::from_utf8_lossy(&attr.value).to_ascii_lowercase();
                                unit_scale = match u.as_str() {
                                    "micron" => 0.001,
                                    "millimeter" => 1.0,
                                    "centimeter" => 10.0,
                                    "meter" => 1000.0,
                                    "inch" => 25.4,
                                    "foot" => 304.8,
                                    _ => 1.0,
                                };
                            }
                        }
                    }
                    "basematerials" => {
                        for attr in e.attributes().flatten() {
                            if attr.key.local_name().as_ref() == b"id" {
                                cur_mat_id = std::str::from_utf8(&attr.value).ok().and_then(|v| v.parse().ok());
                            }
                        }
                    }
                    "base" => {
                        if let Some(mid) = cur_mat_id {
                            for attr in e.attributes().flatten() {
                                if attr.key.local_name().as_ref() == b"displaycolor" {
                                    if let Ok(val) = std::str::from_utf8(&attr.value) {
                                        if let Some(rgba) = parse_hex_color(&val) {
                                            base_materials.entry(mid).or_default().push(rgba);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    "object" => {
                        let mut id = 0u32;
                        let mut name = String::new();
                        let mut pid: Option<u32> = None;
                        let mut pindex: Option<usize> = None;
                        for attr in e.attributes().flatten() {
                            let k = attr.key.local_name();
                            let val = String::from_utf8_lossy(&attr.value);
                            match k.as_ref() {
                                b"id" => id = val.parse().unwrap_or(0),
                                b"name" => name = val.to_string(),
                                b"pid" => pid = val.parse().ok(),
                                b"pindex" => pindex = val.parse().ok(),
                                _ => {}
                            }
                        }
                        let color = pid
                            .and_then(|p| base_materials.get(&p))
                            .and_then(|v| v.get(pindex.unwrap_or(0)))
                            .copied();
                        cur_obj = Some(ObjectDef {
                            id,
                            name: if name.is_empty() { format!("零件 #{id}") } else { name },
                            positions: Vec::new(),
                            indices: Vec::new(),
                            components: Vec::new(),
                            color,
                        });
                    }
                    "vertex" => {
                        if let Some(obj) = cur_obj.as_mut() {
                            let (mut x, mut y, mut z) = (0.0f32, 0.0f32, 0.0f32);
                            for attr in e.attributes().flatten() {
                                let val = String::from_utf8_lossy(&attr.value);
                                match attr.key.local_name().as_ref() {
                                    b"x" => x = val.parse().unwrap_or(0.0),
                                    b"y" => y = val.parse().unwrap_or(0.0),
                                    b"z" => z = val.parse().unwrap_or(0.0),
                                    _ => {}
                                }
                            }
                            obj.positions
                                .push([x * unit_scale, y * unit_scale, z * unit_scale]);
                        }
                    }
                    "triangle" => {
                        if let Some(obj) = cur_obj.as_mut() {
                            let (mut v1, mut v2, mut v3) = (0u32, 0u32, 0u32);
                            for attr in e.attributes().flatten() {
                                let val = String::from_utf8_lossy(&attr.value);
                                match attr.key.local_name().as_ref() {
                                    b"v1" => v1 = val.parse().unwrap_or(0),
                                    b"v2" => v2 = val.parse().unwrap_or(0),
                                    b"v3" => v3 = val.parse().unwrap_or(0),
                                    _ => {}
                                }
                            }
                            obj.indices.push(v1);
                            obj.indices.push(v2);
                            obj.indices.push(v3);
                        }
                    }
                    "component" => {
                        if let Some(obj) = cur_obj.as_mut() {
                            let mut cid = 0u32;
                            let mut mat = Mat4::IDENTITY;
                            for attr in e.attributes().flatten() {
                                let val = String::from_utf8_lossy(&attr.value);
                                match attr.key.local_name().as_ref() {
                                    b"objectid" => cid = val.parse().unwrap_or(0),
                                    b"transform" => mat = parse_3mf_matrix(&val, unit_scale),
                                    _ => {}
                                }
                            }
                            obj.components.push((cid, mat));
                        }
                    }
                    "item" => {
                        let mut oid = 0u32;
                        let mut mat = Mat4::IDENTITY;
                        for attr in e.attributes().flatten() {
                            let val = String::from_utf8_lossy(&attr.value);
                            match attr.key.local_name().as_ref() {
                                b"objectid" => oid = val.parse().unwrap_or(0),
                                b"transform" => mat = parse_3mf_matrix(&val, unit_scale),
                                _ => {}
                            }
                        }
                        if oid != 0 {
                            build_items.push((oid, mat));
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::End(ref e)) => {
                let ln = e.local_name();
                let tag = String::from_utf8_lossy(ln.as_ref()).to_ascii_lowercase();
                if tag == "object" {
                    if let Some(obj) = cur_obj.take() {
                        objects.insert(obj.id, obj);
                    }
                } else if tag == "basematerials" {
                    cur_mat_id = None;
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(CoreError::Parse(format!("3MF XML 解析错误: {e}"))),
            _ => {}
        }
        buf.clear();
    }

    if build_items.is_empty() {
        for &id in objects.keys() {
            build_items.push((id, Mat4::IDENTITY));
        }
    }

    let mut nodes = vec![AssemblyNode {
        id: 0,
        name: title.clone(),
        parent: None,
        children: Vec::new(),
        local_transform: Mat4::IDENTITY,
        world_transform: Mat4::IDENTITY,
        part_index: None,
        explode_vector: glam::Vec3::ZERO,
        visible: true,
        opacity: 1.0,
        source_path: Some(path.to_path_buf()),
    }];
    let mut parts_out = Vec::new();
    let mut obj_part_cache: HashMap<u32, usize> = HashMap::new();

    fn instantiate_3mf(
        oid: u32,
        mat: Mat4,
        parent_id: usize,
        objects: &HashMap<u32, ObjectDef>,
        nodes: &mut Vec<AssemblyNode>,
        parts_out: &mut Vec<PartMesh>,
        obj_part_cache: &mut HashMap<u32, usize>,
        depth: usize,
    ) {
        if depth > 16 {
            return;
        }
        let Some(obj) = objects.get(&oid) else { return };
        let nid = nodes.len();
        let part_index = if !obj.indices.is_empty() {
            let pidx = *obj_part_cache.entry(oid).or_insert_with(|| {
                let idx = parts_out.len();
                let color = obj.color.unwrap_or_else(|| {
                    if objects.len() > 1 {
                        PART_PALETTE[idx % PART_PALETTE.len()]
                    } else {
                        DEFAULT_CAD_COLOR
                    }
                });
                let mut part = PartMesh {
                    name: obj.name.clone(),
                    positions: obj.positions.clone(),
                    normals: Vec::new(),
                    colors: Vec::new(),
                    indices: obj.indices.clone(),
                    faces: Vec::new(),
                    edges: Vec::new(),
                    default_color: color,
                    mass: MassProperties::default(),
                };
                finalize_part_mesh(&mut part, 28.0);
                parts_out.push(part);
                idx
            });
            Some(pidx)
        } else {
            None
        };

        nodes.push(AssemblyNode {
            id: nid,
            name: obj.name.clone(),
            parent: Some(parent_id),
            children: Vec::new(),
            local_transform: mat,
            world_transform: Mat4::IDENTITY,
            part_index,
            explode_vector: glam::Vec3::ZERO,
            visible: true,
            opacity: 1.0,
            source_path: None,
        });
        nodes[parent_id].children.push(nid);

        for &(cid, cmat) in &obj.components {
            instantiate_3mf(
                cid,
                cmat,
                nid,
                objects,
                nodes,
                parts_out,
                obj_part_cache,
                depth + 1,
            );
        }
    }

    for (oid, mat) in build_items {
        instantiate_3mf(
            oid,
            mat,
            0,
            &objects,
            &mut nodes,
            &mut parts_out,
            &mut obj_part_cache,
            0,
        );
    }

    if parts_out.is_empty() {
        return Err(CoreError::Parse("3MF 文件中未找到有效几何体".into()));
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

fn parse_hex_color(s: &str) -> Option<[f32; 4]> {
    let hex = s.trim().trim_start_matches('#');
    if hex.len() == 6 || hex.len() == 8 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()? as f32 / 255.0;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()? as f32 / 255.0;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()? as f32 / 255.0;
        let a = if hex.len() == 8 {
            u8::from_str_radix(&hex[6..8], 16).ok()? as f32 / 255.0
        } else {
            1.0
        };
        Some([r, g, b, a])
    } else {
        None
    }
}

/// 3MF 矩阵为 12 个浮点数（4x3 行主序仿射矩阵）：m00 m01 m02 m10 m11 m12 m20 m21 m22 m30 m31 m32
fn parse_3mf_matrix(s: &str, unit_scale: f32) -> Mat4 {
    let v: Vec<f32> = s
        .split_whitespace()
        .filter_map(|t| t.parse::<f32>().ok())
        .collect();
    if v.len() != 12 {
        return Mat4::IDENTITY;
    }
    Mat4::from_cols(
        Vec4::new(v[0], v[1], v[2], 0.0),
        Vec4::new(v[3], v[4], v[5], 0.0),
        Vec4::new(v[6], v[7], v[8], 0.0),
        Vec4::new(v[9] * unit_scale, v[10] * unit_scale, v[11] * unit_scale, 1.0),
    )
}
