#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod settings;
mod shell_ext;
mod single_instance;
mod theme;
mod updater;
mod viewcube;

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;
use settings::{AppSettings, load_system_cjk_font_bytes};
use single_instance::InstanceOutcome;

pub const APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/app_icon_64.png");

pub fn decode_app_icon_rgba() -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(APP_ICON_PNG));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for chunk in buf.chunks_exact(3) {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        _ => return None,
    };
    Some((info.width, info.height, rgba))
}

fn load_app_icon() -> Option<egui::IconData> {
    let (width, height, rgba) = decode_app_icon_rgba()?;
    Some(egui::IconData {
        rgba,
        width,
        height,
    })
}

fn setup_cjk_fonts(ctx: &egui::Context) {
    if let Some(bytes) = load_system_cjk_font_bytes() {
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "system_cjk".to_owned(),
            Arc::new(egui::FontData::from_owned(bytes)),
        );
        if let Some(prop) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
            prop.insert(0, "system_cjk".to_owned());
        }
        if let Some(mono) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
            mono.push("system_cjk".to_owned());
        }
        ctx.set_fonts(fonts);
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct LaunchOptions {
    pub explode: Option<f32>,
    pub clip_y: Option<f32>,
    pub split: bool,
    pub clay: bool,
    pub demo_diff: bool,
    pub show_about: bool,
}

fn main() -> eframe::Result<()> {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if raw_args.iter().any(|a| a == "--register-context-menu") {
        let _ = shell_ext::register_context_menu();
        return Ok(());
    }
    if raw_args.iter().any(|a| a == "--unregister-context-menu") {
        let _ = shell_ext::unregister_context_menu();
        return Ok(());
    }

    let mut settings = AppSettings::load();
    let mut initial_paths: Vec<PathBuf> = Vec::new();
    let mut launch_opts = LaunchOptions::default();
    let mut no_single_instance = false;
    let mut idx = 0;
    while idx < raw_args.len() {
        let arg = &raw_args[idx];
        if arg == "--light" {
            settings.dark_theme = false;
        } else if arg == "--dark" {
            settings.dark_theme = true;
        } else if arg == "--split" {
            launch_opts.split = true;
        } else if arg == "--clay" {
            launch_opts.clay = true;
        } else if arg == "--demo-diff" {
            launch_opts.demo_diff = true;
        } else if arg == "--about" {
            launch_opts.show_about = true;
        } else if arg == "--new-window" {
            no_single_instance = true;
        } else if arg == "--explode" && idx + 1 < raw_args.len() {
            launch_opts.explode = raw_args[idx + 1].parse::<f32>().ok();
            idx += 1;
        } else if arg == "--clip-y" && idx + 1 < raw_args.len() {
            launch_opts.clip_y = raw_args[idx + 1].parse::<f32>().ok();
            idx += 1;
        } else if !arg.starts_with("--") {
            initial_paths.push(PathBuf::from(arg));
        }
        idx += 1;
    }

    let instance_guard = if no_single_instance {
        single_instance::dummy_public_guard()
    } else {
        match single_instance::acquire_or_forward(&initial_paths) {
            InstanceOutcome::ForwardedToExisting => return Ok(()),
            InstanceOutcome::Primary(guard) => guard,
        }
    };

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Zen3D — 极致轻量离线 3D CAD 看图器")
        .with_inner_size([1360.0, 860.0])
        .with_min_inner_size([860.0, 560.0])
        .with_drag_and_drop(true);
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(icon);
    }

    let native_options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    eframe::run_native(
        "Zen3D",
        native_options,
        Box::new(move |cc| {
            setup_cjk_fonts(&cc.egui_ctx);
            theme::apply_zen3d_theme(&cc.egui_ctx, settings.dark_theme);
            instance_guard.attach_egui_context(cc.egui_ctx.clone());
            Ok(Box::new(app::Zen3dApp::new(
                cc,
                initial_paths,
                settings,
                instance_guard,
                launch_opts,
            )))
        }),
    )
}
