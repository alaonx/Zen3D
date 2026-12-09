//! Windows 资源管理器右键菜单与「打开方式 (OpenWithProgids)」集成（免管理员 HKCU，零外部依赖）

#[cfg(target_os = "windows")]
mod win_impl {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};

    type Hkey = isize;
    const HKEY_CURRENT_USER: Hkey = 0x8000_0001u32 as isize;
    const KEY_WRITE: u32 = 0x0002_0006;
    const REG_SZ: u32 = 1;
    const ERROR_SUCCESS: i32 = 0;
    const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
    const SHCNF_IDLIST: u32 = 0x0000;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegCreateKeyExW(
            hkey: Hkey,
            lp_sub_key: *const u16,
            reserved: u32,
            lp_class: *const u16,
            dw_options: u32,
            sam_desired: u32,
            lp_security_attributes: *const core::ffi::c_void,
            phk_result: *mut Hkey,
            lpdw_disposition: *mut u32,
        ) -> i32;
        fn RegOpenKeyExW(
            hkey: Hkey,
            lp_sub_key: *const u16,
            ul_options: u32,
            sam_desired: u32,
            phk_result: *mut Hkey,
        ) -> i32;
        fn RegSetValueExW(
            hkey: Hkey,
            lp_value_name: *const u16,
            reserved: u32,
            dw_type: u32,
            lp_data: *const u8,
            cb_data: u32,
        ) -> i32;
        fn RegDeleteValueW(hkey: Hkey, lp_value_name: *const u16) -> i32;
        fn RegDeleteTreeW(hkey: Hkey, lp_sub_key: *const u16) -> i32;
        fn RegCloseKey(hkey: Hkey) -> i32;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHChangeNotify(
            w_event_id: i32,
            u_flags: u32,
            dw_item1: *const core::ffi::c_void,
            dw_item2: *const core::ffi::c_void,
        );
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    fn set_sz(subkey: &str, name: Option<&str>, value: &str) -> Result<(), String> {
        let sub_w = to_wide(subkey);
        let mut hkey: Hkey = 0;
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                sub_w.as_ptr(),
                0,
                null(),
                0,
                KEY_WRITE,
                null(),
                &mut hkey,
                null_mut(),
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(format!("创建注册表项失败 ({subkey}): {rc}"));
        }
        let name_w = name.map(to_wide);
        let val_w = to_wide(value);
        let rc_set = unsafe {
            RegSetValueExW(
                hkey,
                name_w.as_ref().map_or(null(), |v| v.as_ptr()),
                0,
                REG_SZ,
                val_w.as_ptr() as *const u8,
                (val_w.len() * 2) as u32,
            )
        };
        unsafe { RegCloseKey(hkey) };
        if rc_set != ERROR_SUCCESS {
            return Err(format!("写入注册表值失败 ({subkey}): {rc_set}"));
        }
        Ok(())
    }

    fn delete_value(subkey: &str, value_name: &str) {
        let sub_w = to_wide(subkey);
        let mut hkey: Hkey = 0;
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub_w.as_ptr(), 0, KEY_WRITE, &mut hkey) }
            == ERROR_SUCCESS
        {
            let vw = to_wide(value_name);
            unsafe {
                let _ = RegDeleteValueW(hkey, vw.as_ptr());
                RegCloseKey(hkey);
            }
        }
    }

    fn delete_tree(subkey: &str) {
        let sub_w = to_wide(subkey);
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, sub_w.as_ptr());
        }
    }

    const PROG_ENTRIES: &[(&str, &str, &str)] = &[
        (".step", "Zen3D.step", "STEP 3D CAD Model"),
        (".stp", "Zen3D.stp", "STEP 3D CAD Model"),
        (".iges", "Zen3D.iges", "IGES 3D CAD Model"),
        (".igs", "Zen3D.igs", "IGES 3D CAD Model"),
        (".brep", "Zen3D.brep", "OpenCASCADE BREP 3D Model"),
        (".stl", "Zen3D.stl", "STL 3D Mesh"),
        (".obj", "Zen3D.obj", "Wavefront OBJ 3D Model"),
        (".3mf", "Zen3D.3mf", "3MF Manufacturing Model"),
        (".ply", "Zen3D.ply", "PLY 3D Mesh"),
        (".glb", "Zen3D.glb", "glTF Binary 3D Model"),
        (".gltf", "Zen3D.gltf", "glTF 3D Model"),
    ];

    pub fn register() -> Result<String, String> {
        let exe_path = std::env::current_exe().map_err(|e| e.to_string())?;
        let exe = exe_path.to_str().ok_or("可执行文件路径无效")?;
        let icon_val = format!("\"{exe}\",0");
        let cmd_file = format!("\"{exe}\" \"%1\"");
        let cmd_bg = format!("\"{exe}\" \"%V\"");

        for &(ext, progid, desc) in PROG_ENTRIES {
            let prog_key = format!(r"Software\Classes\{progid}");
            set_sz(&prog_key, None, desc)?;
            set_sz(&prog_key, Some("FriendlyTypeName"), desc)?;
            set_sz(&format!(r"{prog_key}\DefaultIcon"), None, &icon_val)?;
            set_sz(&format!(r"{prog_key}\shell\open"), None, "用 Zen3D 打开")?;
            set_sz(&format!(r"{prog_key}\shell\open"), Some("Icon"), &icon_val)?;
            set_sz(&format!(r"{prog_key}\shell\open\command"), None, &cmd_file)?;

            set_sz(&format!(r"Software\Classes\{ext}\OpenWithProgids"), Some(progid), "")?;
            set_sz(&format!(r"Software\Classes\{ext}\OpenWithList\zen3d.exe"), None, "")?;

            let sfa = format!(r"Software\Classes\SystemFileAssociations\{ext}\shell\Zen3D");
            set_sz(&sfa, None, "用 Zen3D 查看 3D 模型")?;
            set_sz(&sfa, Some("Icon"), &icon_val)?;
            set_sz(&format!(r"{sfa}\command"), None, &cmd_file)?;
        }

        let dir_key = r"Software\Classes\Directory\shell\Zen3D";
        set_sz(dir_key, None, "用 Zen3D 打开此文件夹 3D 模型")?;
        set_sz(dir_key, Some("Icon"), &icon_val)?;
        set_sz(&format!(r"{dir_key}\command"), None, &cmd_file)?;

        let dir_bg_key = r"Software\Classes\Directory\Background\shell\Zen3D";
        set_sz(dir_bg_key, None, "用 Zen3D 打开此文件夹 3D 模型")?;
        set_sz(dir_bg_key, Some("Icon"), &icon_val)?;
        set_sz(&format!(r"{dir_bg_key}\command"), None, &cmd_bg)?;

        let app_key = r"Software\Classes\Applications\zen3d.exe";
        set_sz(app_key, Some("FriendlyAppName"), "Zen3D")?;
        set_sz(&format!(r"{app_key}\DefaultIcon"), None, &icon_val)?;
        set_sz(&format!(r"{app_key}\shell\open"), None, "用 Zen3D 打开")?;
        set_sz(&format!(r"{app_key}\shell\open"), Some("Icon"), &icon_val)?;
        set_sz(&format!(r"{app_key}\shell\open\command"), None, &cmd_file)?;
        for &(ext, _, _) in PROG_ENTRIES {
            set_sz(&format!(r"{app_key}\SupportedTypes"), Some(ext), "")?;
        }

        unsafe {
            SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, null(), null());
        }
        Ok("已成功注册 Zen3D 右键菜单与 3D 文件打开方式（当前用户）".into())
    }

    pub fn unregister() -> Result<String, String> {
        for &(ext, progid, _) in PROG_ENTRIES {
            delete_tree(&format!(r"Software\Classes\{progid}"));
            delete_value(&format!(r"Software\Classes\{ext}\OpenWithProgids"), progid);
            delete_tree(&format!(r"Software\Classes\{ext}\OpenWithList\zen3d.exe"));
            delete_tree(&format!(
                r"Software\Classes\SystemFileAssociations\{ext}\shell\Zen3D"
            ));
        }
        delete_tree(r"Software\Classes\Directory\shell\Zen3D");
        delete_tree(r"Software\Classes\Directory\Background\shell\Zen3D");
        delete_tree(r"Software\Classes\Applications\zen3d.exe");
        unsafe {
            SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, null(), null());
        }
        Ok("已移除 Zen3D Windows 右键菜单与文件关联".into())
    }
}

pub fn register_context_menu() -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        win_impl::register()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err("当前系统无需注册 Windows 右键菜单".into())
    }
}

pub fn unregister_context_menu() -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        win_impl::unregister()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err("当前系统无需卸载 Windows 右键菜单".into())
    }
}
