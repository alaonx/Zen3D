use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use glam::Mat4;

use crate::geometry::DEFAULT_CAD_COLOR;
use crate::scene::{
    Aabb, AnalyticSurface, AssemblyNode, EdgeKind, EdgePolyline, FaceSpan, MassProperties,
    ParseBackend, PartMesh, SceneDocument,
};
use crate::{CoreError, CoreResult};

/// 必须与 native/occt-kernel/zen3d_occt.h 严格保持 ABI 一致
pub const ZEN3D_OCCT_ABI_VERSION: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OcctFaceInfo {
    pub tri_start: u32,
    pub tri_count: u32,
    pub color: [f32; 4],
    /// 0=Freeform, 1=Plane, 2=Cylinder, 3=Cone, 4=Sphere, 5=Torus
    pub surface_kind: u32,
    /// Plane: origin(0..3), normal(3..6)
    /// Cylinder: origin(0..3), axis(3..6), radius(6)
    /// Cone: apex(0..3), axis(3..6), half_angle(6)
    /// Sphere: center(0..3), radius(6)
    /// Torus: center(0..3), axis(3..6), major_r(6), minor_r(7)
    pub params: [f64; 8],
    pub area_mm2: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OcctEdgeInfo {
    pub point_start: u32,
    pub point_count: u32,
    /// 0=Line, 1=Circle, 2=Curve
    pub kind: u32,
    /// Circle: center(0..3), normal(3..6), radius(6)
    pub params: [f64; 7],
    pub length_mm: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OcctPartView {
    pub name: *const c_char,
    pub positions: *const [f32; 3],
    pub vertex_count: u32,
    pub normals: *const [f32; 3],
    pub indices: *const u32,
    pub index_count: u32,
    pub faces: *const OcctFaceInfo,
    pub face_count: u32,
    pub edge_points: *const [f32; 3],
    pub edge_point_count: u32,
    pub edges: *const OcctEdgeInfo,
    pub edge_count: u32,
    pub default_color: [f32; 4],
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    pub volume_mm3: f64,
    pub surface_area_mm2: f64,
    pub center_of_mass: [f64; 3],
    pub is_solid_volume: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OcctNodeView {
    pub name: *const c_char,
    pub parent_index: i32,
    pub part_index: i32,
    /// 4x4 列主序局部变换矩阵
    pub local_matrix: [f32; 16],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OcctSceneView {
    pub abi_version: u32,
    pub parts: *const OcctPartView,
    pub part_count: u32,
    pub nodes: *const OcctNodeView,
    pub node_count: u32,
}

type FnVersion = unsafe extern "C" fn() -> *const c_char;
type FnLoadFile = unsafe extern "C" fn(*const c_char, f64, f64, *mut *mut c_void) -> i32;
type FnGetScene = unsafe extern "C" fn(*const c_void, *mut OcctSceneView) -> i32;
type FnFreeScene = unsafe extern "C" fn(*mut c_void);
type FnLastError = unsafe extern "C" fn() -> *const c_char;

/// 动态加载的 OCCT 工业内核句柄（运行期零外部 crate 依赖）
struct OcctLibrary {
    path: PathBuf,
    version: String,
    _handle: *mut c_void,
    fn_load: FnLoadFile,
    fn_get_scene: FnGetScene,
    fn_free: FnFreeScene,
    fn_last_error: FnLastError,
}

unsafe impl Send for OcctLibrary {}
unsafe impl Sync for OcctLibrary {}

static OCCT_LIB: OnceLock<Option<OcctLibrary>> = OnceLock::new();

#[derive(Debug, Clone)]
pub struct OcctKernelStatus {
    pub available: bool,
    pub version: Option<String>,
    pub library_path: Option<PathBuf>,
}

/// 查询当前进程是否已检测到 zen3d_occt 工业动态内核
pub fn occt_kernel_status() -> OcctKernelStatus {
    match get_or_load_occt() {
        Some(lib) => OcctKernelStatus {
            available: true,
            version: Some(lib.version.clone()),
            library_path: Some(lib.path.clone()),
        },
        None => OcctKernelStatus {
            available: false,
            version: None,
            library_path: None,
        },
    }
}

/// 尝试通过 OCCT 工业动态内核加载 STEP / IGES / BREP 文件
pub fn try_load_with_occt(
    path: &Path,
    linear_deflection: f64,
    angular_deflection: f64,
) -> Option<CoreResult<SceneDocument>> {
    let lib = get_or_load_occt()?;
    Some(load_via_library(
        lib,
        path,
        linear_deflection,
        angular_deflection,
    ))
}

fn get_or_load_occt() -> Option<&'static OcctLibrary> {
    OCCT_LIB.get_or_init(probe_and_load_occt).as_ref()
}

fn candidate_library_paths() -> Vec<PathBuf> {
    #[cfg(target_os = "windows")]
    const LIB_NAME: &str = "zen3d_occt.dll";
    #[cfg(target_os = "macos")]
    const LIB_NAME: &str = "libzen3d_occt.dylib";
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    const LIB_NAME: &str = "libzen3d_occt.so";

    let mut list = Vec::new();
    if let Ok(env_path) = std::env::var("ZEN3D_OCCT_PATH") {
        list.push(PathBuf::from(env_path));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            list.push(dir.join(LIB_NAME));
            list.push(dir.join("kernels").join(LIB_NAME));
            // macOS .app bundle: Contents/Frameworks/
            list.push(dir.join("../Frameworks").join(LIB_NAME));
            // 开发期 target/debug 或 target/release 相对定位到 native/occt-kernel/build
            list.push(dir.join("../../native/occt-kernel/build").join(LIB_NAME));
            list.push(dir.join("../../native/occt-kernel/build/Release").join(LIB_NAME));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        list.push(cwd.join(LIB_NAME));
        list.push(cwd.join("native/occt-kernel/build").join(LIB_NAME));
        list.push(cwd.join("native/occt-kernel/build/Release").join(LIB_NAME));
    }
    list
}

fn probe_and_load_occt() -> Option<OcctLibrary> {
    for path in candidate_library_paths() {
        if !path.is_file() {
            continue;
        }
        if let Some(lib) = unsafe { load_native_library(&path) } {
            return Some(lib);
        }
    }
    None
}

#[cfg(target_os = "windows")]
unsafe fn load_native_library(path: &Path) -> Option<OcctLibrary> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
        fn FreeLibrary(h_module: *mut c_void) -> i32;
    }

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
    if handle.is_null() {
        return None;
    }

    let load_sym = |name: &[u8]| -> Option<*mut c_void> {
        let p = unsafe { GetProcAddress(handle, name.as_ptr()) };
        (!p.is_null()).then_some(p)
    };

    let (Some(p_ver), Some(p_load), Some(p_get), Some(p_free), Some(p_err)) = (
        load_sym(b"zen3d_occt_version\0"),
        load_sym(b"zen3d_occt_load_file\0"),
        load_sym(b"zen3d_occt_get_scene\0"),
        load_sym(b"zen3d_occt_free_scene\0"),
        load_sym(b"zen3d_occt_last_error\0"),
    ) else {
        unsafe {
            FreeLibrary(handle);
        }
        return None;
    };

    let fn_ver: FnVersion = unsafe { std::mem::transmute(p_ver) };
    let version = unsafe {
        let c = fn_ver();
        if c.is_null() {
            "OCCT".to_string()
        } else {
            CStr::from_ptr(c).to_string_lossy().to_string()
        }
    };

    Some(OcctLibrary {
        path: path.to_path_buf(),
        version,
        _handle: handle,
        fn_load: unsafe { std::mem::transmute(p_load) },
        fn_get_scene: unsafe { std::mem::transmute(p_get) },
        fn_free: unsafe { std::mem::transmute(p_free) },
        fn_last_error: unsafe { std::mem::transmute(p_err) },
    })
}

#[cfg(not(target_os = "windows"))]
unsafe fn load_native_library(path: &Path) -> Option<OcctLibrary> {
    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: i32) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> i32;
    }
    const RTLD_NOW: i32 = 2;
    let cpath = CString::new(path.to_string_lossy().as_bytes()).ok()?;
    let handle = unsafe { dlopen(cpath.as_ptr(), RTLD_NOW) };
    if handle.is_null() {
        return None;
    }
    let load_sym = |name: &[u8]| -> Option<*mut c_void> {
        let p = unsafe { dlsym(handle, name.as_ptr() as *const c_char) };
        (!p.is_null()).then_some(p)
    };
    let (Some(p_ver), Some(p_load), Some(p_get), Some(p_free), Some(p_err)) = (
        load_sym(b"zen3d_occt_version\0"),
        load_sym(b"zen3d_occt_load_file\0"),
        load_sym(b"zen3d_occt_get_scene\0"),
        load_sym(b"zen3d_occt_free_scene\0"),
        load_sym(b"zen3d_occt_last_error\0"),
    ) else {
        unsafe {
            dlclose(handle);
        }
        return None;
    };

    let fn_ver: FnVersion = unsafe { std::mem::transmute(p_ver) };
    let version = unsafe {
        let c = fn_ver();
        if c.is_null() {
            "OCCT".to_string()
        } else {
            CStr::from_ptr(c).to_string_lossy().to_string()
        }
    };

    Some(OcctLibrary {
        path: path.to_path_buf(),
        version,
        _handle: handle,
        fn_load: unsafe { std::mem::transmute(p_load) },
        fn_get_scene: unsafe { std::mem::transmute(p_get) },
        fn_free: unsafe { std::mem::transmute(p_free) },
        fn_last_error: unsafe { std::mem::transmute(p_err) },
    })
}

fn load_via_library(
    lib: &OcctLibrary,
    path: &Path,
    linear_deflection: f64,
    angular_deflection: f64,
) -> CoreResult<SceneDocument> {
    let cpath = CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| CoreError::Parse("文件路径包含非法空字符".into()))?;
    let mut handle: *mut c_void = std::ptr::null_mut();

    let rc = unsafe { (lib.fn_load)(cpath.as_ptr(), linear_deflection, angular_deflection, &mut handle) };
    if rc != 0 || handle.is_null() {
        let msg = unsafe {
            let e = (lib.fn_last_error)();
            if e.is_null() {
                format!("OCCT 加载失败 (错误码 {rc})")
            } else {
                CStr::from_ptr(e).to_string_lossy().to_string()
            }
        };
        return Err(CoreError::Parse(msg));
    }

    struct HandleGuard<'a> {
        lib: &'a OcctLibrary,
        handle: *mut c_void,
    }
    impl Drop for HandleGuard<'_> {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe { (self.lib.fn_free)(self.handle) };
            }
        }
    }
    let _guard = HandleGuard { lib, handle };

    let mut view = std::mem::MaybeUninit::<OcctSceneView>::zeroed();
    let g_rc = unsafe { (lib.fn_get_scene)(handle, view.as_mut_ptr()) };
    if g_rc != 0 {
        return Err(CoreError::Parse("读取 OCCT 场景视图失败".into()));
    }
    let view = unsafe { view.assume_init() };
    if view.abi_version != ZEN3D_OCCT_ABI_VERSION {
        return Err(CoreError::Parse(format!(
            "zen3d_occt ABI 版本不匹配 (期望 {}, 实际 {})",
            ZEN3D_OCCT_ABI_VERSION, view.abi_version
        )));
    }

    let title = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "STEP 模型".to_string());

    let c_parts = if view.part_count > 0 && !view.parts.is_null() {
        unsafe { std::slice::from_raw_parts(view.parts, view.part_count as usize) }
    } else {
        &[]
    };
    let c_nodes = if view.node_count > 0 && !view.nodes.is_null() {
        unsafe { std::slice::from_raw_parts(view.nodes, view.node_count as usize) }
    } else {
        &[]
    };

    let mut parts_out = Vec::with_capacity(c_parts.len());
    for (idx, cp) in c_parts.iter().enumerate() {
        let name = if cp.name.is_null() {
            format!("零件 #{}", idx + 1)
        } else {
            unsafe { CStr::from_ptr(cp.name) }
                .to_string_lossy()
                .to_string()
        };
        let positions = if cp.vertex_count > 0 && !cp.positions.is_null() {
            unsafe { std::slice::from_raw_parts(cp.positions, cp.vertex_count as usize) }.to_vec()
        } else {
            Vec::new()
        };
        let normals = if cp.vertex_count > 0 && !cp.normals.is_null() {
            unsafe { std::slice::from_raw_parts(cp.normals, cp.vertex_count as usize) }.to_vec()
        } else {
            Vec::new()
        };
        let indices = if cp.index_count > 0 && !cp.indices.is_null() {
            unsafe { std::slice::from_raw_parts(cp.indices, cp.index_count as usize) }.to_vec()
        } else {
            Vec::new()
        };

        let c_faces = if cp.face_count > 0 && !cp.faces.is_null() {
            unsafe { std::slice::from_raw_parts(cp.faces, cp.face_count as usize) }
        } else {
            &[]
        };
        let faces = c_faces
            .iter()
            .map(|cf| {
                let surface = match cf.surface_kind {
                    1 => AnalyticSurface::Plane {
                        origin: [cf.params[0], cf.params[1], cf.params[2]],
                        normal: [cf.params[3], cf.params[4], cf.params[5]],
                    },
                    2 => AnalyticSurface::Cylinder {
                        origin: [cf.params[0], cf.params[1], cf.params[2]],
                        axis: [cf.params[3], cf.params[4], cf.params[5]],
                        radius: cf.params[6],
                    },
                    3 => AnalyticSurface::Cone {
                        apex: [cf.params[0], cf.params[1], cf.params[2]],
                        axis: [cf.params[3], cf.params[4], cf.params[5]],
                        half_angle: cf.params[6],
                    },
                    4 => AnalyticSurface::Sphere {
                        center: [cf.params[0], cf.params[1], cf.params[2]],
                        radius: cf.params[6],
                    },
                    5 => AnalyticSurface::Torus {
                        center: [cf.params[0], cf.params[1], cf.params[2]],
                        axis: [cf.params[3], cf.params[4], cf.params[5]],
                        major_radius: cf.params[6],
                        minor_radius: cf.params[7],
                    },
                    _ => AnalyticSurface::Freeform,
                };
                FaceSpan {
                    tri_start: cf.tri_start,
                    tri_count: cf.tri_count,
                    color: cf.color,
                    surface,
                    area: cf.area_mm2,
                }
            })
            .collect();

        let all_edge_pts = if cp.edge_point_count > 0 && !cp.edge_points.is_null() {
            unsafe { std::slice::from_raw_parts(cp.edge_points, cp.edge_point_count as usize) }
        } else {
            &[]
        };
        let c_edges = if cp.edge_count > 0 && !cp.edges.is_null() {
            unsafe { std::slice::from_raw_parts(cp.edges, cp.edge_count as usize) }
        } else {
            &[]
        };
        let mut edges = Vec::with_capacity(c_edges.len());
        for ce in c_edges {
            let s = ce.point_start as usize;
            let e = s.saturating_add(ce.point_count as usize).min(all_edge_pts.len());
            if e <= s + 1 {
                continue;
            }
            let kind = match ce.kind {
                0 => EdgeKind::Line,
                1 => EdgeKind::Circle {
                    center: [ce.params[0], ce.params[1], ce.params[2]],
                    normal: [ce.params[3], ce.params[4], ce.params[5]],
                    radius: ce.params[6],
                },
                _ => EdgeKind::Curve,
            };
            edges.push(EdgePolyline {
                points: all_edge_pts[s..e].to_vec(),
                kind,
                length: ce.length_mm,
            });
        }

        let default_color = if cp.default_color[3] > 0.0 {
            cp.default_color
        } else {
            DEFAULT_CAD_COLOR
        };
        let mut part = PartMesh {
            name,
            positions,
            normals,
            colors: Vec::new(),
            indices,
            faces,
            edges,
            default_color,
            mass: MassProperties {
                bounds: Aabb {
                    min: cp.bounds_min,
                    max: cp.bounds_max,
                },
                volume_mm3: cp.volume_mm3,
                surface_area_mm2: cp.surface_area_mm2,
                center_of_mass: cp.center_of_mass,
                is_solid_volume: cp.is_solid_volume != 0,
            },
        };
        part.sync_vertex_colors_from_faces();
        parts_out.push(part);
    }

    let mut nodes_out = Vec::with_capacity(c_nodes.len() + 1);
    let mut roots = Vec::new();
    if c_nodes.is_empty() {
        nodes_out.push(AssemblyNode {
            id: 0,
            name: title.clone(),
            parent: None,
            children: (1..=parts_out.len()).collect(),
            local_transform: Mat4::IDENTITY,
            world_transform: Mat4::IDENTITY,
            part_index: None,
            explode_vector: glam::Vec3::ZERO,
            visible: true,
            opacity: 1.0,
            source_path: Some(path.to_path_buf()),
        });
        roots.push(0);
        for (i, p) in parts_out.iter().enumerate() {
            nodes_out.push(AssemblyNode {
                id: i + 1,
                name: p.name.clone(),
                parent: Some(0),
                children: Vec::new(),
                local_transform: Mat4::IDENTITY,
                world_transform: Mat4::IDENTITY,
                part_index: Some(i),
                explode_vector: glam::Vec3::ZERO,
                visible: true,
                opacity: 1.0,
                source_path: None,
            });
        }
    } else {
        for (i, cn) in c_nodes.iter().enumerate() {
            let name = if cn.name.is_null() {
                format!("组件 #{}", i + 1)
            } else {
                unsafe { CStr::from_ptr(cn.name) }
                    .to_string_lossy()
                    .to_string()
            };
            let parent = (cn.parent_index >= 0 && (cn.parent_index as usize) < c_nodes.len())
                .then_some(cn.parent_index as usize);
            let part_index = (cn.part_index >= 0 && (cn.part_index as usize) < parts_out.len())
                .then_some(cn.part_index as usize);
            if parent.is_none() {
                roots.push(i);
            }
            nodes_out.push(AssemblyNode {
                id: i,
                name,
                parent,
                children: Vec::new(),
                local_transform: Mat4::from_cols_array(&cn.local_matrix),
                world_transform: Mat4::IDENTITY,
                part_index,
                explode_vector: glam::Vec3::ZERO,
                visible: true,
                opacity: 1.0,
                source_path: parent.is_none().then(|| path.to_path_buf()),
            });
        }
        for i in 0..nodes_out.len() {
            if let Some(p) = nodes_out[i].parent {
                nodes_out[p].children.push(i);
            }
        }
    }

    let mut doc = SceneDocument {
        title,
        source_path: Some(path.to_path_buf()),
        backend: ParseBackend::OcctKernel,
        warnings: Vec::new(),
        nodes: nodes_out,
        roots,
        parts: parts_out,
        bounds: Aabb::empty(),
        correction: Default::default(),
    };
    doc.rebuild_transforms_and_bounds();
    Ok(doc)
}
