pub mod gltf;
pub mod obj;
pub mod ply;
pub mod step_lite;
pub mod stl;
pub mod threemf;

use std::path::Path;

use crate::occt_ffi;
use crate::scene::SceneDocument;
use crate::{CoreError, CoreResult};

/// 全部支持的 3D 文件扩展名（小写）
pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    "step", "stp", "iges", "igs", "brep", "brp", "stl", "obj", "3mf", "ply", "gltf", "glb",
];

pub fn is_supported_3d_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| SUPPORTED_EXTENSIONS.contains(&s.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// 根据扩展名自动路由到最优内核（网格走纯 Rust 极速引擎，STEP/IGES 优先走 OCCT 工业核，未装时无缝回退纯 Rust STEP 引擎）
pub fn load_scene_file(path: &Path) -> CoreResult<SceneDocument> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "stl" => stl::load_stl(path),
        "obj" => obj::load_obj(path),
        "ply" => ply::load_ply(path),
        "3mf" => threemf::load_3mf(path),
        "gltf" | "glb" => gltf::load_gltf(path),
        "step" | "stp" => {
            if let Some(res) = occt_ffi::try_load_with_occt(path, 0.08, 0.35) {
                return res;
            }
            step_lite::load_step_lite(path)
        }
        "iges" | "igs" | "brep" | "brp" => {
            if let Some(res) = occt_ffi::try_load_with_occt(path, 0.08, 0.35) {
                return res;
            }
            Err(CoreError::NeedsOcctKernel(format!(
                "当前为纯 Rust 极速单文件模式，打开 .{ext} 工业曲面格式需要同目录下的 zen3d_occt 工业内核动态库。"
            )))
        }
        other => Err(CoreError::UnsupportedFormat(other.to_string())),
    }
}
