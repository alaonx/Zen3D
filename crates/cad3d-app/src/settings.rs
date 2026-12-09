use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// 鼠标旋转/平移操作习惯（兼顾通用 3D 与 SolidWorks 机械工程师肌肉记忆）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MousePreset {
    /// 默认：左/右键拖拽旋转，中键平移，滚轮缩放
    Standard,
    /// SolidWorks 习惯：中键旋转，Ctrl+中键平移，滚轮缩放
    SolidWorks,
}

impl Default for MousePreset {
    fn default() -> Self {
        Self::Standard
    }
}

impl MousePreset {
    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "标准 3D（右键旋转 / 中键平移）",
            Self::SolidWorks => "SolidWorks（中键旋转 / Ctrl+中键平移）",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub dark_theme: bool,
    pub mouse_preset: MousePreset,
    pub show_grid: bool,
    pub material_index: usize,
    pub custom_density: f64,
    pub transparent_screenshot: bool,
    pub recent_files: Vec<PathBuf>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            dark_theme: false,
            mouse_preset: MousePreset::Standard,
            show_grid: true,
            material_index: 0,
            custom_density: 7.85,
            transparent_screenshot: false,
            recent_files: Vec::new(),
        }
    }
}

pub fn app_data_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return Some(PathBuf::from(appdata).join("Zen3D"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return Some(
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("Zen3D"),
            );
        }
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            return Some(PathBuf::from(xdg).join("zen3d"));
        }
        if let Ok(home) = std::env::var("HOME") {
            return Some(PathBuf::from(home).join(".config").join("zen3d"));
        }
    }
    None
}

impl AppSettings {
    pub fn load() -> Self {
        let Some(path) = app_data_dir().map(|d| d.join("settings.json")) else {
            return Self::default();
        };
        let Ok(raw) = fs::read_to_string(&path) else {
            return Self::default();
        };
        let cleaned = raw.trim_start_matches('\u{feff}');
        serde_json::from_str(cleaned).unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(dir) = app_data_dir() else { return };
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("settings.json");
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }

    pub fn push_recent(&mut self, path: PathBuf) {
        self.recent_files.retain(|p| p != &path);
        self.recent_files.insert(0, path);
        self.recent_files.truncate(12);
        self.save();
    }
}

/// 读取操作系统原生中文字体（零内置大字库体积负担）
pub fn load_system_cjk_font_bytes() -> Option<Vec<u8>> {
    #[cfg(target_os = "windows")]
    let candidates = [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\Deng.ttf",
    ];
    #[cfg(target_os = "macos")]
    let candidates = [
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
    ];
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let candidates = [
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
    ];

    for p in candidates {
        if let Ok(bytes) = fs::read(p) {
            return Some(bytes);
        }
    }
    None
}
