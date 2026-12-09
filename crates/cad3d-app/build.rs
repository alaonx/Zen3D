use std::env;
use std::fs;
use std::path::PathBuf;

/// 零外部依赖将 Zen3D 多分辨率品牌图标 (assets/app_icon.ico) 打包为 Windows .res 并嵌入 zen3d.exe。
fn main() {
    println!("cargo:rerun-if-changed=../../assets/app_icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico_path = manifest_dir.join("../../assets/app_icon.ico");
    let Ok(ico) = fs::read(&ico_path) else {
        println!("cargo:warning=未找到应用图标 {}", ico_path.display());
        return;
    };
    if ico.len() < 6 {
        return;
    }
    let reserved = u16::from_le_bytes([ico[0], ico[1]]);
    let ico_type = u16::from_le_bytes([ico[2], ico[3]]);
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    if reserved != 0 || ico_type != 1 || count == 0 || ico.len() < 6 + count * 16 {
        return;
    }

    let mut res = Vec::with_capacity(ico.len() + 512);
    write_res_header(&mut res, 0, 0, 0, 0, 0);

    let mut group_data = Vec::with_capacity(6 + count * 14);
    group_data.extend_from_slice(&ico[0..6]);

    for i in 0..count {
        let entry = &ico[6 + i * 16..6 + (i + 1) * 16];
        let bytes_in_res = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
        let img_offset = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
        if img_offset + bytes_in_res > ico.len() {
            return;
        }
        let icon_id = (i + 1) as u16;
        group_data.extend_from_slice(&entry[0..12]);
        group_data.extend_from_slice(&icon_id.to_le_bytes());
        write_res_entry(&mut res, 3, icon_id, &ico[img_offset..img_offset + bytes_in_res]);
    }

    write_res_entry(&mut res, 14, 1, &group_data);

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let res_path = out_dir.join("app_icon.res");
    fs::write(&res_path, &res).expect("写入 app_icon.res 失败");
    println!("cargo:rustc-link-arg-bin=zen3d={}", res_path.display());
}

fn write_res_header(
    out: &mut Vec<u8>,
    data_size: u32,
    res_type: u16,
    res_id: u16,
    mem_flags: u16,
    lang_id: u16,
) {
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_type.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&mem_flags.to_le_bytes());
    out.extend_from_slice(&lang_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
}

fn write_res_entry(out: &mut Vec<u8>, res_type: u16, res_id: u16, data: &[u8]) {
    write_res_header(out, data.len() as u32, res_type, res_id, 0x1030, 0x0000);
    out.extend_from_slice(data);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}
