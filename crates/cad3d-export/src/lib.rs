use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

use cad3d_core::scene::{SceneDocument, estimate_weight_grams};
use flate2::Compression;
use flate2::write::DeflateEncoder;
use glam::{Mat4, Vec3};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ExportError {
    #[error("文件写入失败: {0}")]
    Io(#[from] std::io::Error),
    #[error("场景中没有可导出的可见几何体")]
    EmptyScene,
}

pub type ExportResult<T> = Result<T, ExportError>;

/// 导出目标格式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    StlBinary,
    Obj,
    ThreeMf,
    Glb,
}

impl ExportFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::StlBinary => "Binary STL (.stl)",
            Self::Obj => "Wavefront OBJ + MTL (.obj)",
            Self::ThreeMf => "3MF 工业制造包 (.3mf)",
            Self::Glb => "glTF 2.0 二进制 (.glb)",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::StlBinary => "stl",
            Self::Obj => "obj",
            Self::ThreeMf => "3mf",
            Self::Glb => "glb",
        }
    }
}

struct ExportPart {
    name: String,
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    indices: Vec<u32>,
    color: [f32; 4],
}

fn collect_visible_parts(doc: &SceneDocument, explode_factor: f32) -> ExportResult<Vec<ExportPart>> {
    let mut out = Vec::new();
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
        if part.indices.len() < 3 {
            continue;
        }
        let wm = doc.effective_node_transform(node.id, explode_factor);
        let positions: Vec<[f32; 3]> = part
            .positions
            .iter()
            .map(|&p| wm.transform_point3(Vec3::from_array(p)).to_array())
            .collect();
        let normals: Vec<[f32; 3]> = part
            .normals
            .iter()
            .map(|&n| {
                wm.transform_vector3(Vec3::from_array(n))
                    .normalize_or_zero()
                    .to_array()
            })
            .collect();
        out.push(ExportPart {
            name: sanitize_name(&node.name),
            positions,
            normals,
            indices: part.indices.clone(),
            color: part.default_color,
        });
    }
    if out.is_empty() {
        return Err(ExportError::EmptyScene);
    }
    Ok(out)
}

fn sanitize_name(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if c.is_control() || c == '\n' || c == '\r' { '_' } else { c })
        .collect();
    if cleaned.trim().is_empty() {
        "Part".to_string()
    } else {
        cleaned.trim().to_string()
    }
}

/// 导出装配体可见零件 BOM 尺寸与重量汇总表（带 UTF-8 BOM，Excel / WPS 双击直开零乱码）
pub fn export_bom_csv(
    doc: &SceneDocument,
    path: &Path,
    material_name: &str,
    density_g_cm3: f64,
) -> ExportResult<usize> {
    struct BomRow {
        name: String,
        qty: usize,
        size_mm: [f64; 3],
        volume_cm3: f64,
        area_cm2: f64,
        is_solid: bool,
    }

    // 按 part_index 聚合相同零件实例的数量 Qty，保留首次出现顺序
    let mut rows: BTreeMap<usize, BomRow> = BTreeMap::new();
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
        let scale_x = node.world_transform.col(0).truncate().length() as f64;
        let scale_y = node.world_transform.col(1).truncate().length() as f64;
        let scale_z = node.world_transform.col(2).truncate().length() as f64;
        let vol_scale = (scale_x * scale_y * scale_z).abs().max(1e-12);
        let area_scale = vol_scale.powf(2.0 / 3.0);

        rows.entry(pidx)
            .and_modify(|r| r.qty += 1)
            .or_insert_with(|| {
                let wb = part.mass.bounds.transform(node.world_transform);
                let sz = wb.size();
                BomRow {
                    name: part.name.clone(),
                    qty: 1,
                    size_mm: [sz.x as f64, sz.y as f64, sz.z as f64],
                    volume_cm3: (part.mass.volume_mm3 * vol_scale) / 1000.0,
                    area_cm2: (part.mass.surface_area_mm2 * area_scale) / 100.0,
                    is_solid: part.mass.is_solid_volume,
                }
            });
    }

    if rows.is_empty() {
        return Err(ExportError::EmptyScene);
    }

    let mut w = BufWriter::new(File::create(path)?);
    // 写入 UTF-8 BOM 确保 Excel / WPS 双击直接打开零中文乱码
    w.write_all(&[0xEF, 0xBB, 0xBF])?;
    writeln!(
        w,
        "序号,零件名称,数量,长L(mm),宽W(mm),高H(mm),单件体积(cm3),单件表面积(cm2),材质,密度(g/cm3),单件重量(g),小计重量(kg),实体状态"
    )?;

    let mut total_qty = 0usize;
    let mut total_vol = 0.0_f64;
    let mut total_area = 0.0_f64;
    let mut total_grams = 0.0_f64;

    for (idx, (_, r)) in rows.iter().enumerate() {
        let unit_g = if r.is_solid {
            estimate_weight_grams(r.volume_cm3 * 1000.0, density_g_cm3)
        } else {
            0.0
        };
        let sub_g = unit_g * r.qty as f64;
        total_qty += r.qty;
        total_vol += r.volume_cm3 * r.qty as f64;
        total_area += r.area_cm2 * r.qty as f64;
        total_grams += sub_g;

        writeln!(
            w,
            "{},{},{},{:.2},{:.2},{:.2},{:.3},{:.2},{},{:.2},{:.2},{:.4},{}",
            idx + 1,
            csv_escape(&r.name),
            r.qty,
            r.size_mm[0],
            r.size_mm[1],
            r.size_mm[2],
            r.volume_cm3,
            r.area_cm2,
            csv_escape(material_name),
            density_g_cm3,
            unit_g,
            sub_g / 1000.0,
            if r.is_solid { "闭合实体" } else { "开放曲面" }
        )?;
    }

    writeln!(
        w,
        "合计,{},{},,,,{:.3},{:.2},{},{:.2},{:.2},{:.4},",
        csv_escape(&doc.title),
        total_qty,
        total_vol,
        total_area,
        csv_escape(material_name),
        density_g_cm3,
        total_grams,
        total_grams / 1000.0,
    )?;
    w.flush()?;
    Ok(rows.len())
}

fn csv_escape(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// 一键导出当前可见模型至目标格式
pub fn export_scene(
    doc: &SceneDocument,
    path: &Path,
    format: ExportFormat,
    explode_factor: f32,
) -> ExportResult<()> {
    let parts = collect_visible_parts(doc, explode_factor)?;
    match format {
        ExportFormat::StlBinary => write_binary_stl(&parts, path),
        ExportFormat::Obj => write_obj_and_mtl(&parts, path),
        ExportFormat::ThreeMf => write_3mf(&parts, path),
        ExportFormat::Glb => write_glb(&parts, path),
    }
}

fn write_binary_stl(parts: &[ExportPart], path: &Path) -> ExportResult<()> {
    let total_tris: usize = parts.iter().map(|p| p.indices.len() / 3).sum();
    let mut w = BufWriter::new(File::create(path)?);
    let mut header = [0u8; 80];
    let tag = b"Zen3D Binary STL Export (unit: mm)";
    header[..tag.len()].copy_from_slice(tag);
    w.write_all(&header)?;
    w.write_all(&(total_tris as u32).to_le_bytes())?;

    for part in parts {
        for tri in part.indices.chunks_exact(3) {
            let p0 = Vec3::from_array(part.positions[tri[0] as usize]);
            let p1 = Vec3::from_array(part.positions[tri[1] as usize]);
            let p2 = Vec3::from_array(part.positions[tri[2] as usize]);
            let n = (p1 - p0).cross(p2 - p0).normalize_or_zero();
            for v in [n, p0, p1, p2] {
                w.write_all(&v.x.to_le_bytes())?;
                w.write_all(&v.y.to_le_bytes())?;
                w.write_all(&v.z.to_le_bytes())?;
            }
            w.write_all(&0u16.to_le_bytes())?;
        }
    }
    w.flush()?;
    Ok(())
}

fn write_obj_and_mtl(parts: &[ExportPart], path: &Path) -> ExportResult<()> {
    let mtl_path = path.with_extension("mtl");
    let mtl_name = mtl_path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "model.mtl".to_string());

    let mut obj = BufWriter::new(File::create(path)?);
    let mut mtl = BufWriter::new(File::create(&mtl_path)?);
    writeln!(obj, "# Exported by Zen3D (unit: mm)")?;
    writeln!(obj, "mtllib {mtl_name}")?;
    writeln!(mtl, "# Zen3D Material Library")?;

    let mut v_offset = 1u32;
    let mut vn_offset = 1u32;

    for (idx, part) in parts.iter().enumerate() {
        let mat_id = format!("mat_{idx}");
        writeln!(mtl, "newmtl {mat_id}")?;
        writeln!(
            mtl,
            "Kd {:.4} {:.4} {:.4}",
            part.color[0], part.color[1], part.color[2]
        )?;
        writeln!(mtl, "Ks 0.25 0.25 0.25\nNs 32.0\nd {:.4}\n", part.color[3])?;

        writeln!(obj, "o {}", part.name.replace(' ', "_"))?;
        writeln!(obj, "usemtl {mat_id}")?;
        for p in &part.positions {
            writeln!(obj, "v {:.6} {:.6} {:.6}", p[0], p[1], p[2])?;
        }
        for n in &part.normals {
            writeln!(obj, "vn {:.6} {:.6} {:.6}", n[0], n[1], n[2])?;
        }
        let has_n = part.normals.len() == part.positions.len();
        for tri in part.indices.chunks_exact(3) {
            let a = tri[0] + v_offset;
            let b = tri[1] + v_offset;
            let c = tri[2] + v_offset;
            if has_n {
                let na = tri[0] + vn_offset;
                let nb = tri[1] + vn_offset;
                let nc = tri[2] + vn_offset;
                writeln!(obj, "f {a}//{na} {b}//{nb} {c}//{nc}")?;
            } else {
                writeln!(obj, "f {a} {b} {c}")?;
            }
        }
        v_offset += part.positions.len() as u32;
        vn_offset += part.normals.len() as u32;
    }

    obj.flush()?;
    mtl.flush()?;
    Ok(())
}

/// 导出符合 3MF Core Specification v1.2.3 的多零件工业制造包（零外部 ZIP crate）
fn write_3mf(parts: &[ExportPart], path: &Path) -> ExportResult<()> {
    let content_types = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml" />
  <Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml" />
</Types>
"#;
    let rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel" />
</Relationships>
"#;

    let mut model = String::with_capacity(64 * 1024);
    model.push_str(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <model unit=\"millimeter\" xml:lang=\"en-US\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\">\n\
         <resources>\n\
         <basematerials id=\"1\">\n",
    );
    for (i, p) in parts.iter().enumerate() {
        let r = (p.color[0].clamp(0.0, 1.0) * 255.0).round() as u8;
        let g = (p.color[1].clamp(0.0, 1.0) * 255.0).round() as u8;
        let b = (p.color[2].clamp(0.0, 1.0) * 255.0).round() as u8;
        model.push_str(&format!(
            "  <base name=\"m{i}\" displaycolor=\"#{r:02X}{g:02X}{b:02X}\" />\n"
        ));
    }
    model.push_str("</basematerials>\n");

    for (i, p) in parts.iter().enumerate() {
        let oid = i + 2;
        let escaped = xml_escape(&p.name);
        model.push_str(&format!(
            "<object id=\"{oid}\" name=\"{escaped}\" type=\"model\" pid=\"1\" pindex=\"{i}\">\n<mesh>\n<vertices>\n"
        ));
        for v in &p.positions {
            model.push_str(&format!(
                "<vertex x=\"{:.5}\" y=\"{:.5}\" z=\"{:.5}\" />\n",
                v[0], v[1], v[2]
            ));
        }
        model.push_str("</vertices>\n<triangles>\n");
        for tri in p.indices.chunks_exact(3) {
            model.push_str(&format!(
                "<triangle v1=\"{}\" v2=\"{}\" v3=\"{}\" />\n",
                tri[0], tri[1], tri[2]
            ));
        }
        model.push_str("</triangles>\n</mesh>\n</object>\n");
    }
    model.push_str("</resources>\n<build>\n");
    for i in 0..parts.len() {
        model.push_str(&format!("  <item objectid=\"{}\" />\n", i + 2));
    }
    model.push_str("</build>\n</model>\n");

    let zip_bytes = build_zip_archive(&[
        ("[Content_Types].xml", content_types.as_bytes()),
        ("_rels/.rels", rels.as_bytes()),
        ("3D/3dmodel.model", model.as_bytes()),
    ])?;
    fs::write(path, zip_bytes)?;
    Ok(())
}

/// 导出单文件二进制 glTF 2.0 (.glb)，自动转回标准 Y-Up
fn write_glb(parts: &[ExportPart], path: &Path) -> ExportResult<()> {
    let zup_to_yup = Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2);

    let mut bin: Vec<u8> = Vec::new();
    let mut buffer_views = Vec::new();
    let mut accessors = Vec::new();
    let mut materials = Vec::new();
    let mut meshes = Vec::new();
    let mut nodes = Vec::new();

    for (idx, part) in parts.iter().enumerate() {
        let mut min_p = [f32::INFINITY; 3];
        let mut max_p = [f32::NEG_INFINITY; 3];

        // 1. POSITION
        pad_4(&mut bin);
        let pos_off = bin.len();
        for &p in &part.positions {
            let vp = zup_to_yup.transform_point3(Vec3::from_array(p)).to_array();
            for k in 0..3 {
                min_p[k] = min_p[k].min(vp[k]);
                max_p[k] = max_p[k].max(vp[k]);
                bin.extend_from_slice(&vp[k].to_le_bytes());
            }
        }
        let pos_len = bin.len() - pos_off;
        let pos_bv = buffer_views.len();
        buffer_views.push(serde_json::json!({
            "buffer": 0, "byteOffset": pos_off, "byteLength": pos_len, "target": 34962
        }));
        let pos_acc = accessors.len();
        accessors.push(serde_json::json!({
            "bufferView": pos_bv, "componentType": 5126, "count": part.positions.len(),
            "type": "VEC3", "min": min_p, "max": max_p
        }));

        // 2. NORMAL
        pad_4(&mut bin);
        let nrm_off = bin.len();
        for i in 0..part.positions.len() {
            let n = part.normals.get(i).copied().unwrap_or([0.0, 0.0, 1.0]);
            let vn = zup_to_yup
                .transform_vector3(Vec3::from_array(n))
                .normalize_or_zero()
                .to_array();
            for k in 0..3 {
                bin.extend_from_slice(&vn[k].to_le_bytes());
            }
        }
        let nrm_len = bin.len() - nrm_off;
        let nrm_bv = buffer_views.len();
        buffer_views.push(serde_json::json!({
            "buffer": 0, "byteOffset": nrm_off, "byteLength": nrm_len, "target": 34962
        }));
        let nrm_acc = accessors.len();
        accessors.push(serde_json::json!({
            "bufferView": nrm_bv, "componentType": 5126, "count": part.positions.len(), "type": "VEC3"
        }));

        // 3. INDICES
        pad_4(&mut bin);
        let idx_off = bin.len();
        for &vi in &part.indices {
            bin.extend_from_slice(&vi.to_le_bytes());
        }
        let idx_len = bin.len() - idx_off;
        let idx_bv = buffer_views.len();
        buffer_views.push(serde_json::json!({
            "buffer": 0, "byteOffset": idx_off, "byteLength": idx_len, "target": 34963
        }));
        let idx_acc = accessors.len();
        accessors.push(serde_json::json!({
            "bufferView": idx_bv, "componentType": 5125, "count": part.indices.len(), "type": "SCALAR"
        }));

        materials.push(serde_json::json!({
            "name": format!("mat_{idx}"),
            "pbrMetallicRoughness": {
                "baseColorFactor": part.color,
                "metallicFactor": 0.25,
                "roughnessFactor": 0.55
            }
        }));
        meshes.push(serde_json::json!({
            "name": part.name,
            "primitives": [{
                "attributes": { "POSITION": pos_acc, "NORMAL": nrm_acc },
                "indices": idx_acc,
                "material": idx
            }]
        }));
        nodes.push(serde_json::json!({
            "name": part.name,
            "mesh": idx
        }));
    }

    pad_4(&mut bin);
    let node_indices: Vec<usize> = (0..nodes.len()).collect();
    let gltf = serde_json::json!({
        "asset": { "version": "2.0", "generator": "Zen3D" },
        "scene": 0,
        "scenes": [{ "nodes": node_indices }],
        "nodes": nodes,
        "meshes": meshes,
        "materials": materials,
        "accessors": accessors,
        "bufferViews": buffer_views,
        "buffers": [{ "byteLength": bin.len() }]
    });

    let mut json_bytes = serde_json::to_vec(&gltf).unwrap_or_default();
    while json_bytes.len() % 4 != 0 {
        json_bytes.push(b' ');
    }

    let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut out = BufWriter::new(File::create(path)?);
    out.write_all(b"glTF")?;
    out.write_all(&2u32.to_le_bytes())?;
    out.write_all(&(total_len as u32).to_le_bytes())?;
    // JSON Chunk
    out.write_all(&(json_bytes.len() as u32).to_le_bytes())?;
    out.write_all(&0x4E4F534Au32.to_le_bytes())?;
    out.write_all(&json_bytes)?;
    // BIN Chunk
    out.write_all(&(bin.len() as u32).to_le_bytes())?;
    out.write_all(&0x004E4942u32.to_le_bytes())?;
    out.write_all(&bin)?;
    out.flush()?;
    Ok(())
}

fn pad_4(v: &mut Vec<u8>) {
    while v.len() % 4 != 0 {
        v.push(0);
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// 极简零依赖标准 ZIP 归档构建器（Deflate 压缩 + IEEE CRC32）
fn build_zip_archive(entries: &[(&str, &[u8])]) -> ExportResult<Vec<u8>> {
    let mut out = Vec::new();
    let mut central = Vec::new();

    for &(name, raw) in entries {
        let local_off = out.len() as u32;
        let crc = crc32_ieee(raw);
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(raw)?;
        let comp = enc.finish()?;

        let name_b = name.as_bytes();
        // Local file header
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20u16.to_le_bytes()); // version
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&8u16.to_le_bytes()); // deflate
        out.extend_from_slice(&0u16.to_le_bytes()); // time
        out.extend_from_slice(&0u16.to_le_bytes()); // date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_b);
        out.extend_from_slice(&comp);

        // Central directory header
        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&8u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        central.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&local_off.to_le_bytes());
        central.extend_from_slice(name_b);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);

    // End of central directory
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(out)
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;
    use cad3d_core::{create_demo_assembly, load_file};

    #[test]
    fn export_and_reload_all_four_formats() {
        let doc = create_demo_assembly();
        let tmp = std::env::temp_dir().join("zen3d_export_test");
        let _ = fs::create_dir_all(&tmp);

        for (fmt, fname) in [
            (ExportFormat::StlBinary, "demo.stl"),
            (ExportFormat::Obj, "demo.obj"),
            (ExportFormat::ThreeMf, "demo.3mf"),
            (ExportFormat::Glb, "demo.glb"),
        ] {
            let p = tmp.join(fname);
            export_scene(&doc, &p, fmt, 0.0).expect("导出失败");
            let reloaded = load_file(&p).expect("重新加载导出文件失败");
            assert!(
                reloaded.total_triangles() > 100,
                "{fname} 重新加载三角形数异常"
            );
        }

        // 验证 BOM CSV 聚合导出（4 颗 M8 螺栓应自动聚合为数量 4，共 5 个唯一零件行）
        let bom_path = tmp.join("demo_bom.csv");
        let unique_rows = export_bom_csv(&doc, &bom_path, "碳钢 Q235", 7.85).expect("BOM 导出失败");
        assert_eq!(unique_rows, 5);
        let bytes = fs::read(&bom_path).unwrap();
        assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF], "应包含 UTF-8 BOM");
        let text = String::from_utf8_lossy(&bytes[3..]);
        assert!(text.contains("M8 紧固螺栓,4,"));
        assert!(text.contains("合计,"));
    }
}
