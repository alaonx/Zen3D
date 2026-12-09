use std::fs;
use std::path::Path;

use glam::Mat4;

use crate::geometry::{DEFAULT_CAD_COLOR, finalize_part_mesh};
use crate::scene::{AssemblyNode, MassProperties, ParseBackend, PartMesh, SceneDocument};
use crate::{CoreError, CoreResult};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlyFormat {
    Ascii,
    BinaryLe,
    BinaryBe,
}

#[derive(Clone, Copy)]
enum PlyType {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

impl PlyType {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "char" | "int8" => Some(Self::I8),
            "uchar" | "uint8" => Some(Self::U8),
            "short" | "int16" => Some(Self::I16),
            "ushort" | "uint16" => Some(Self::U16),
            "int" | "int32" => Some(Self::I32),
            "uint" | "uint32" => Some(Self::U32),
            "float" | "float32" => Some(Self::F32),
            "double" | "float64" => Some(Self::F64),
            _ => None,
        }
    }

    fn size(self) -> usize {
        match self {
            Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 => 2,
            Self::I32 | Self::U32 | Self::F32 => 4,
            Self::F64 => 8,
        }
    }
}

enum PlyProp {
    Scalar { ty: PlyType, name: String },
    List { count_ty: PlyType, item_ty: PlyType, name: String },
}

struct PlyElement {
    name: String,
    count: usize,
    props: Vec<PlyProp>,
}

/// 加载 ASCII / Binary PLY 网格文件
pub fn load_ply(path: &Path) -> CoreResult<SceneDocument> {
    let data = fs::read(path)?;
    let title = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "PLY 模型".to_string());

    let (header_end, format, elements) = parse_ply_header(&data)?;
    let body = &data[header_end..];

    let (positions, colors, indices) = match format {
        PlyFormat::Ascii => parse_ply_ascii(body, &elements)?,
        PlyFormat::BinaryLe => parse_ply_binary(body, &elements, true)?,
        PlyFormat::BinaryBe => parse_ply_binary(body, &elements, false)?,
    };

    if positions.is_empty() || indices.is_empty() {
        return Err(CoreError::Parse("PLY 文件不包含有效三角形网格".to_string()));
    }

    let mut part = PartMesh {
        name: title.clone(),
        positions,
        normals: Vec::new(),
        colors,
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

fn parse_ply_header(data: &[u8]) -> CoreResult<(usize, PlyFormat, Vec<PlyElement>)> {
    let mut pos = 0usize;
    let mut format = PlyFormat::Ascii;
    let mut elements: Vec<PlyElement> = Vec::new();
    let mut found_end = false;

    while pos < data.len() {
        let start = pos;
        while pos < data.len() && data[pos] != b'\n' {
            pos += 1;
        }
        let line_bytes = &data[start..pos];
        if pos < data.len() && data[pos] == b'\n' {
            pos += 1;
        }
        let line = String::from_utf8_lossy(line_bytes).trim().to_string();
        if line == "end_header" {
            found_end = true;
            break;
        }
        let toks: Vec<&str> = line.split_whitespace().collect();
        if toks.is_empty() {
            continue;
        }
        match toks[0] {
            "format" if toks.len() >= 2 => {
                format = match toks[1] {
                    "ascii" => PlyFormat::Ascii,
                    "binary_little_endian" => PlyFormat::BinaryLe,
                    "binary_big_endian" => PlyFormat::BinaryBe,
                    other => return Err(CoreError::Parse(format!("不支持的 PLY 格式: {other}"))),
                };
            }
            "element" if toks.len() >= 3 => {
                let count = toks[2]
                    .parse::<usize>()
                    .map_err(|_| CoreError::Parse("PLY element count 无效".into()))?;
                elements.push(PlyElement {
                    name: toks[1].to_string(),
                    count,
                    props: Vec::new(),
                });
            }
            "property" if toks.len() >= 3 => {
                if let Some(el) = elements.last_mut() {
                    if toks[1] == "list" && toks.len() >= 5 {
                        let cty = PlyType::parse(toks[2])
                            .ok_or_else(|| CoreError::Parse("PLY list count 类型未知".into()))?;
                        let ity = PlyType::parse(toks[3])
                            .ok_or_else(|| CoreError::Parse("PLY list item 类型未知".into()))?;
                        el.props.push(PlyProp::List {
                            count_ty: cty,
                            item_ty: ity,
                            name: toks[4].to_string(),
                        });
                    } else if let Some(ty) = PlyType::parse(toks[1]) {
                        el.props.push(PlyProp::Scalar {
                            ty,
                            name: toks[2].to_string(),
                        });
                    }
                }
            }
            _ => {}
        }
    }

    if !found_end {
        return Err(CoreError::Parse("PLY 缺少 end_header".into()));
    }
    Ok((pos, format, elements))
}

fn parse_ply_ascii(
    body: &[u8],
    elements: &[PlyElement],
) -> CoreResult<(Vec<[f32; 3]>, Vec<[f32; 4]>, Vec<u32>)> {
    let text = String::from_utf8_lossy(body);
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let mut positions = Vec::new();
    let mut colors = Vec::new();
    let mut indices = Vec::new();

    for el in elements {
        if el.name == "vertex" {
            let mut ix = None;
            let mut iy = None;
            let mut iz = None;
            let mut ir = None;
            let mut ig = None;
            let mut ib = None;
            for (i, p) in el.props.iter().enumerate() {
                if let PlyProp::Scalar { name, .. } = p {
                    match name.as_str() {
                        "x" => ix = Some(i),
                        "y" => iy = Some(i),
                        "z" => iz = Some(i),
                        "red" | "r" => ir = Some(i),
                        "green" | "g" => ig = Some(i),
                        "blue" | "b" => ib = Some(i),
                        _ => {}
                    }
                }
            }
            let has_rgb = ir.is_some() && ig.is_some() && ib.is_some();
            for _ in 0..el.count {
                let Some(line) = lines.next() else { break };
                let toks: Vec<&str> = line.split_whitespace().collect();
                let x = ix.and_then(|i| toks.get(i)?.parse::<f32>().ok()).unwrap_or(0.0);
                let y = iy.and_then(|i| toks.get(i)?.parse::<f32>().ok()).unwrap_or(0.0);
                let z = iz.and_then(|i| toks.get(i)?.parse::<f32>().ok()).unwrap_or(0.0);
                positions.push([x, y, z]);
                if has_rgb {
                    let r = ir.and_then(|i| toks.get(i)?.parse::<f32>().ok()).unwrap_or(190.0);
                    let g = ig.and_then(|i| toks.get(i)?.parse::<f32>().ok()).unwrap_or(198.0);
                    let b = ib.and_then(|i| toks.get(i)?.parse::<f32>().ok()).unwrap_or(210.0);
                    let s = if r > 1.0 || g > 1.0 || b > 1.0 { 1.0 / 255.0 } else { 1.0 };
                    colors.push([r * s, g * s, b * s, 1.0]);
                }
            }
        } else if el.name == "face" {
            for _ in 0..el.count {
                let Some(line) = lines.next() else { break };
                let toks: Vec<&str> = line.split_whitespace().collect();
                if toks.len() >= 4 {
                    let n = toks[0].parse::<usize>().unwrap_or(0);
                    if n >= 3 && toks.len() > n {
                        let mut verts = Vec::with_capacity(n);
                        for t in &toks[1..=n] {
                            if let Ok(vi) = t.parse::<u32>() {
                                verts.push(vi);
                            }
                        }
                        for k in 1..verts.len().saturating_sub(1) {
                            indices.push(verts[0]);
                            indices.push(verts[k]);
                            indices.push(verts[k + 1]);
                        }
                    }
                }
            }
        } else {
            for _ in 0..el.count {
                let _ = lines.next();
            }
        }
    }
    Ok((positions, colors, indices))
}

fn read_scalar_f64(data: &[u8], off: &mut usize, ty: PlyType, le: bool) -> CoreResult<f64> {
    let sz = ty.size();
    if *off + sz > data.len() {
        return Err(CoreError::Parse("Binary PLY 数据提前截断".into()));
    }
    let s = &data[*off..*off + sz];
    *off += sz;
    let v = match ty {
        PlyType::I8 => (s[0] as i8) as f64,
        PlyType::U8 => s[0] as f64,
        PlyType::I16 => (if le { i16::from_le_bytes([s[0], s[1]]) } else { i16::from_be_bytes([s[0], s[1]]) }) as f64,
        PlyType::U16 => (if le { u16::from_le_bytes([s[0], s[1]]) } else { u16::from_be_bytes([s[0], s[1]]) }) as f64,
        PlyType::I32 => (if le { i32::from_le_bytes([s[0], s[1], s[2], s[3]]) } else { i32::from_be_bytes([s[0], s[1], s[2], s[3]]) }) as f64,
        PlyType::U32 => (if le { u32::from_le_bytes([s[0], s[1], s[2], s[3]]) } else { u32::from_be_bytes([s[0], s[1], s[2], s[3]]) }) as f64,
        PlyType::F32 => (if le { f32::from_le_bytes([s[0], s[1], s[2], s[3]]) } else { f32::from_be_bytes([s[0], s[1], s[2], s[3]]) }) as f64,
        PlyType::F64 => if le {
            f64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])
        } else {
            f64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])
        },
    };
    Ok(v)
}

fn parse_ply_binary(
    body: &[u8],
    elements: &[PlyElement],
    le: bool,
) -> CoreResult<(Vec<[f32; 3]>, Vec<[f32; 4]>, Vec<u32>)> {
    let mut off = 0usize;
    let mut positions = Vec::new();
    let mut colors = Vec::new();
    let mut indices = Vec::new();

    for el in elements {
        if el.name == "vertex" {
            let has_rgb = el.props.iter().any(|p| {
                matches!(p, PlyProp::Scalar { name, .. } if name == "red" || name == "r")
            });
            for _ in 0..el.count {
                let (mut x, mut y, mut z) = (0.0f32, 0.0f32, 0.0f32);
                let (mut r, mut g, mut b) = (0.76f32, 0.79f32, 0.84f32);
                for p in &el.props {
                    match p {
                        PlyProp::Scalar { ty, name } => {
                            let val = read_scalar_f64(body, &mut off, *ty, le)?;
                            match name.as_str() {
                                "x" => x = val as f32,
                                "y" => y = val as f32,
                                "z" => z = val as f32,
                                "red" | "r" => r = if matches!(ty, PlyType::U8) { val as f32 / 255.0 } else { val as f32 },
                                "green" | "g" => g = if matches!(ty, PlyType::U8) { val as f32 / 255.0 } else { val as f32 },
                                "blue" | "b" => b = if matches!(ty, PlyType::U8) { val as f32 / 255.0 } else { val as f32 },
                                _ => {}
                            }
                        }
                        PlyProp::List { count_ty, item_ty, .. } => {
                            let n = read_scalar_f64(body, &mut off, *count_ty, le)? as usize;
                            off = off.saturating_add(n * item_ty.size());
                        }
                    }
                }
                positions.push([x, y, z]);
                if has_rgb {
                    colors.push([r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0), 1.0]);
                }
            }
        } else if el.name == "face" {
            for _ in 0..el.count {
                for p in &el.props {
                    match p {
                        PlyProp::Scalar { ty, .. } => {
                            let _ = read_scalar_f64(body, &mut off, *ty, le)?;
                        }
                        PlyProp::List { count_ty, item_ty, name } => {
                            let n = read_scalar_f64(body, &mut off, *count_ty, le)? as usize;
                            if name.contains("vertex") || name.contains("ind") {
                                let mut verts = Vec::with_capacity(n);
                                for _ in 0..n {
                                    verts.push(read_scalar_f64(body, &mut off, *item_ty, le)? as u32);
                                }
                                for k in 1..verts.len().saturating_sub(1) {
                                    indices.push(verts[0]);
                                    indices.push(verts[k]);
                                    indices.push(verts[k + 1]);
                                }
                            } else {
                                off = off.saturating_add(n * item_ty.size());
                            }
                        }
                    }
                }
            }
        } else {
            for _ in 0..el.count {
                for p in &el.props {
                    match p {
                        PlyProp::Scalar { ty, .. } => off = off.saturating_add(ty.size()),
                        PlyProp::List { count_ty, item_ty, .. } => {
                            let n = read_scalar_f64(body, &mut off, *count_ty, le)? as usize;
                            off = off.saturating_add(n * item_ty.size());
                        }
                    }
                }
            }
        }
    }

    Ok((positions, colors, indices))
}
