use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use cad3d_core::scene::SceneDocument;
use thiserror::Error;

use crate::camera::OrbitCamera;
use crate::gpu::{Cad3dRenderer, ViewportRenderParams};

#[derive(Debug, Error)]
pub enum RenderExportError {
    #[error("无法初始化 GPU 离屏上下文: {0}")]
    Device(String),
    #[error("文件写入失败: {0}")]
    Io(#[from] std::io::Error),
    #[error("PNG 编码失败: {0}")]
    Png(#[from] png::EncodingError),
}

/// 离屏渲染输出纯内存 RGBA8 图像（零磁盘 IO，直接供系统剪贴板或 4K PNG 编码）
#[derive(Debug, Clone)]
pub struct RenderedRgba {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// 使用已有 wgpu Device/Queue 执行离屏高清渲染（支持一键透明背景，极速零卡顿）
pub fn render_offscreen_rgba(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    doc: &SceneDocument,
    camera: &OrbitCamera,
    width: u32,
    height: u32,
    params: &ViewportRenderParams,
) -> Result<RenderedRgba, RenderExportError> {
    let w = width.clamp(64, 4096);
    let h = height.clamp(64, 4096);

    let mut renderer = Cad3dRenderer::new(device, wgpu::TextureFormat::Rgba8Unorm);
    let slot_id = 9999u64;

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("zen3d_offscreen_enc"),
    });
    renderer.render_slot(device, &mut encoder, slot_id, 1, doc, camera, w, h, params);

    let (tex, rw, rh) = renderer
        .slot_resolve_texture(slot_id)
        .ok_or_else(|| RenderExportError::Device("缺少离屏纹理目标".into()))?;

    let unpadded_bpr = rw * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded_bpr = ((unpadded_bpr + align - 1) / align) * align;
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("zen3d_offscreen_staging"),
        size: (padded_bpr as u64) * (rh as u64),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bpr),
                rows_per_image: Some(rh),
            },
        },
        wgpu::Extent3d {
            width: rw,
            height: rh,
            depth_or_array_layers: 1,
        },
    );

    queue.submit(Some(encoder.finish()));

    let slice = staging.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv()
        .map_err(|e| RenderExportError::Device(e.to_string()))?
        .map_err(|e| RenderExportError::Device(e.to_string()))?;

    let mapped = slice.get_mapped_range();
    let mut rgba = Vec::with_capacity((unpadded_bpr * rh) as usize);
    for row in 0..rh {
        let start = (row * padded_bpr) as usize;
        rgba.extend_from_slice(&mapped[start..start + unpadded_bpr as usize]);
    }
    drop(mapped);
    staging.unmap();

    Ok(RenderedRgba {
        width: rw,
        height: rh,
        rgba,
    })
}

/// 将 RenderedRgba 写入无损 PNG 文件（支持完整透明底 Alpha 通道）
pub fn save_rgba_as_png(img: &RenderedRgba, path: &Path) -> Result<(), RenderExportError> {
    let file = File::create(path)?;
    let writer = BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, img.width, img.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut png_writer = encoder.write_header()?;
    png_writer.write_image_data(&img.rgba)?;
    Ok(())
}

/// 无窗口环境下独立初始化 headless wgpu 设备并离屏渲染（便于自动化验收测试）
pub fn render_headless_png(
    doc: &SceneDocument,
    camera: &OrbitCamera,
    width: u32,
    height: u32,
    params: &ViewportRenderParams,
    out_path: &Path,
) -> Result<(), RenderExportError> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .map_err(|e| RenderExportError::Device(e.to_string()))?;

    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("zen3d_headless_device"),
        ..Default::default()
    }))
    .map_err(|e| RenderExportError::Device(e.to_string()))?;

    let img = render_offscreen_rgba(&device, &queue, doc, camera, width, height, params)?;
    save_rgba_as_png(&img, out_path)
}
