use std::collections::HashMap;

use cad3d_core::scene::{Aabb, SceneDocument};
use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt;

use crate::camera::OrbitCamera;

pub const MSAA_SAMPLES: u32 = 4;

/// 实体渲染显示风格
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderStyle {
    /// 实体 + 锐利 CAD 拓扑轮廓边线（默认工业模式）
    ShadedWithEdges,
    /// 纯实体无边线
    Shaded,
    /// 纯线框模式
    Wireframe,
    /// 半透明 X-Ray 透视模式
    XRay,
}

impl RenderStyle {
    pub fn label(self) -> &'static str {
        match self {
            Self::ShadedWithEdges => "实体+边线",
            Self::Shaded => "纯实体",
            Self::Wireframe => "线框",
            Self::XRay => "透视",
        }
    }
}

/// XYZ 动态剖切轴
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipAxis {
    X,
    Y,
    Z,
}

impl ClipAxis {
    pub fn label(self) -> &'static str {
        match self {
            Self::X => "X 轴",
            Self::Y => "Y 轴",
            Self::Z => "Z 轴",
        }
    }

    pub fn normal(self, invert: bool) -> Vec3 {
        let v = match self {
            Self::X => Vec3::X,
            Self::Y => Vec3::Y,
            Self::Z => Vec3::Z,
        };
        if invert { -v } else { v }
    }
}

/// XYZ 剖切配置
#[derive(Debug, Clone, Copy)]
pub struct ClipConfig {
    pub enabled: bool,
    pub axis: ClipAxis,
    /// 沿包围盒归一化剖切位置 0.0..=1.0
    pub ratio: f32,
    pub invert: bool,
    pub show_cap: bool,
}

impl Default for ClipConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            axis: ClipAxis::Y,
            ratio: 0.5,
            invert: true,
            show_cap: true,
        }
    }
}

impl ClipConfig {
    /// 计算世界空间裁剪平面方程 [nx, ny, nz, d]，点满足 dot(p, n) + d > 0 被裁掉
    pub fn plane_equation(&self, bounds: &Aabb) -> Option<[f32; 4]> {
        if !self.enabled || !bounds.is_valid() {
            return None;
        }
        let n = self.axis.normal(self.invert);
        let idx = match self.axis {
            ClipAxis::X => 0,
            ClipAxis::Y => 1,
            ClipAxis::Z => 2,
        };
        let min_v = bounds.min[idx];
        let max_v = bounds.max[idx];
        let pos = min_v + (max_v - min_v) * self.ratio.clamp(0.01, 0.99);
        let d = if self.invert { pos } else { -pos };
        Some([n.x, n.y, n.z, d])
    }
}

/// 表面外观质感预设
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadingMode {
    /// 金属工程棚拍 PBR（含深黑零件微轮廓高光护航）
    MetallicPbr,
    /// 柔和工程哑光（长时审大装配体护眼无眩光）
    EngineeringMatte,
    /// 精密工程白模（屏蔽原色，专注曲面折痕与倒角光顺度）
    ClayModel,
}

impl Default for ShadingMode {
    fn default() -> Self {
        Self::MetallicPbr
    }
}

impl ShadingMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::MetallicPbr => "金属 PBR",
            Self::EngineeringMatte => "工程哑光",
            Self::ClayModel => "工程白模",
        }
    }

    pub fn shader_flag(self) -> f32 {
        match self {
            Self::MetallicPbr => 0.0,
            Self::EngineeringMatte => 1.0,
            Self::ClayModel => 2.0,
        }
    }
}

/// 单帧渲染参数（由桌面端或离屏导出传入）
#[derive(Debug, Clone)]
pub struct ViewportRenderParams {
    pub style: RenderStyle,
    pub shading: ShadingMode,
    pub dark_theme: bool,
    pub transparent_bg: bool,
    pub show_grid: bool,
    pub show_bounds: bool,
    pub explode_factor: f32,
    pub clip: ClipConfig,
    pub selected_node: Option<usize>,
    pub selected_face: Option<(usize, usize)>,
    /// 额外 3D 叠加线段（测量线、捕捉十字等）
    pub overlay_lines: Vec<([f32; 3], [f32; 3], [f32; 4])>,
}

impl Default for ViewportRenderParams {
    fn default() -> Self {
        Self {
            style: RenderStyle::ShadedWithEdges,
            shading: ShadingMode::MetallicPbr,
            dark_theme: false,
            transparent_bg: false,
            show_grid: true,
            show_bounds: false,
            explode_factor: 0.0,
            clip: ClipConfig::default(),
            selected_node: None,
            selected_face: None,
            overlay_lines: Vec::new(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuMeshVertex {
    pos: [f32; 3],
    normal: [f32; 3],
    color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuLineVertex {
    pos: [f32; 3],
    color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct FrameUniform {
    view_proj: [[f32; 4]; 4],
    eye_pos: [f32; 4],
    clip_plane: [f32; 4],
    flags: [f32; 4],
    bg_top: [f32; 4],
    bg_bottom: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ObjectUniform {
    model: [[f32; 4]; 4],
    tint: [f32; 4],
    extra: [f32; 4],
}

struct PartGpuMesh {
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    index_count: u32,
    edge_vbuf: Option<wgpu::Buffer>,
    edge_vertex_count: u32,
}

struct SceneGpuCache {
    version: u64,
    parts: Vec<PartGpuMesh>,
}

struct ViewportRenderTarget {
    width: u32,
    height: u32,
    msaa_view: wgpu::TextureView,
    resolve_tex: wgpu::Texture,
    resolve_view: wgpu::TextureView,
    depth_stencil_view: wgpu::TextureView,
    blit_bind_group: wgpu::BindGroup,
}

/// Zen3D 核心 3D GPU 渲染器（每个视口槽位独立 4xMSAA + Depth24PlusStencil8 目标，天然支持双分屏与实心剖切）
pub struct Cad3dRenderer {
    pub target_format: wgpu::TextureFormat,
    frame_bgl: wgpu::BindGroupLayout,
    object_bgl: wgpu::BindGroupLayout,
    blit_bgl: wgpu::BindGroupLayout,
    blit_sampler: wgpu::Sampler,

    bg_pipeline: wgpu::RenderPipeline,
    mesh_opaque_pipeline: wgpu::RenderPipeline,
    mesh_alpha_pipeline: wgpu::RenderPipeline,
    stencil_cap_mask_pipeline: wgpu::RenderPipeline,
    cap_fill_pipeline: wgpu::RenderPipeline,
    line_pipeline: wgpu::RenderPipeline,
    blit_pipeline: wgpu::RenderPipeline,

    scenes: HashMap<u64, SceneGpuCache>,
    targets: HashMap<u64, ViewportRenderTarget>,
}

impl Cad3dRenderer {
    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("zen3d_shaders"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders.wgsl").into()),
        });

        let frame_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("zen3d_frame_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let object_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("zen3d_object_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let blit_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("zen3d_blit_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let blit_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("zen3d_blit_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let frame_only_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("zen3d_frame_only_pl"),
            bind_group_layouts: &[Some(&frame_bgl)],
            immediate_size: 0,
        });
        let full_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("zen3d_full_pl"),
            bind_group_layouts: &[Some(&frame_bgl), Some(&object_bgl)],
            immediate_size: 0,
        });
        let blit_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("zen3d_blit_pl"),
            bind_group_layouts: &[Some(&blit_bgl)],
            immediate_size: 0,
        });

        let color_format = wgpu::TextureFormat::Rgba8Unorm;
        let depth_format = wgpu::TextureFormat::Depth24PlusStencil8;

        let msaa_state = wgpu::MultisampleState {
            count: MSAA_SAMPLES,
            mask: !0,
            alpha_to_coverage_enabled: false,
        };

        let mesh_vbuf_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<GpuMeshVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 0,
                    shader_location: 0,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 12,
                    shader_location: 1,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x4,
                    offset: 24,
                    shader_location: 2,
                },
            ],
        };

        let line_vbuf_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<GpuLineVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 0,
                    shader_location: 0,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x4,
                    offset: 12,
                    shader_location: 1,
                },
            ],
        };

        // 1. 背景渐变管线
        let bg_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("zen3d_bg_pipe"),
            layout: Some(&frame_only_pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_bg"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_bg"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: color_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth_format,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: msaa_state,
            multiview_mask: None,
            cache: None,
        });

        // 2. 不透明 PBR 实体管线
        let mesh_opaque_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("zen3d_mesh_opaque_pipe"),
            layout: Some(&full_pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_mesh"),
                buffers: &[mesh_vbuf_layout.clone()],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_mesh"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: color_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None, // 双面渲染确保剖切与薄壁壳无黑洞
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth_format,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 1.5,
                    clamp: 0.0,
                },
            }),
            multisample: msaa_state,
            multiview_mask: None,
            cache: None,
        });

        // 3. 半透明 / X-Ray 实体管线
        let mesh_alpha_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("zen3d_mesh_alpha_pipe"),
            layout: Some(&full_pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_mesh"),
                buffers: &[mesh_vbuf_layout.clone()],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_mesh"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: color_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth_format,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: msaa_state,
            multiview_mask: None,
            cache: None,
        });

        // 4. Stencil 实心剖切计数管线（背面 +1，正面 -1，不写颜色和深度）
        let stencil_cap_mask_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("zen3d_stencil_mask_pipe"),
                layout: Some(&full_pl),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_mesh"),
                    buffers: &[mesh_vbuf_layout],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_stencil_mask"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: color_format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::empty(),
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: depth_format,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: wgpu::StencilState {
                        front: wgpu::StencilFaceState {
                            compare: wgpu::CompareFunction::Always,
                            fail_op: wgpu::StencilOperation::Keep,
                            depth_fail_op: wgpu::StencilOperation::Keep,
                            pass_op: wgpu::StencilOperation::DecrementWrap,
                        },
                        back: wgpu::StencilFaceState {
                            compare: wgpu::CompareFunction::Always,
                            fail_op: wgpu::StencilOperation::Keep,
                            depth_fail_op: wgpu::StencilOperation::Keep,
                            pass_op: wgpu::StencilOperation::IncrementWrap,
                        },
                        read_mask: 0xFF,
                        write_mask: 0xFF,
                    },
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: msaa_state,
                multiview_mask: None,
                cache: None,
            });

        // 5. 剖切平面实心斜线封盖管线（仅在 stencil != 0 处着色）
        let cap_fill_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("zen3d_cap_fill_pipe"),
            layout: Some(&frame_only_pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_cap"),
                buffers: &[line_vbuf_layout.clone()],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_cap"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: color_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth_format,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState {
                    front: wgpu::StencilFaceState {
                        compare: wgpu::CompareFunction::NotEqual,
                        fail_op: wgpu::StencilOperation::Keep,
                        depth_fail_op: wgpu::StencilOperation::Keep,
                        pass_op: wgpu::StencilOperation::Keep,
                    },
                    back: wgpu::StencilFaceState {
                        compare: wgpu::CompareFunction::NotEqual,
                        fail_op: wgpu::StencilOperation::Keep,
                        depth_fail_op: wgpu::StencilOperation::Keep,
                        pass_op: wgpu::StencilOperation::Keep,
                    },
                    read_mask: 0xFF,
                    write_mask: 0x00,
                },
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: msaa_state,
            multiview_mask: None,
            cache: None,
        });

        // 6. 拓扑棱边 / 地面网格 / 3D 测量线管线
        let line_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("zen3d_line_pipe"),
            layout: Some(&full_pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_line"),
                buffers: &[line_vbuf_layout],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_line"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: color_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth_format,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: msaa_state,
            multiview_mask: None,
            cache: None,
        });

        // 7. 贴回 egui 视口 Blit 管线（1x 无深度）
        let blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("zen3d_blit_pipe"),
            layout: Some(&blit_pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_blit"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_blit"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        Self {
            target_format,
            frame_bgl,
            object_bgl,
            blit_bgl,
            blit_sampler,
            bg_pipeline,
            mesh_opaque_pipeline,
            mesh_alpha_pipeline,
            stencil_cap_mask_pipeline,
            cap_fill_pipeline,
            line_pipeline,
            blit_pipeline,
            scenes: HashMap::new(),
            targets: HashMap::new(),
        }
    }

    /// 按版本号同步场景几何到 GPU 缓存（版本号未变时零上传）
    pub fn ensure_scene_uploaded(
        &mut self,
        device: &wgpu::Device,
        slot_id: u64,
        version: u64,
        doc: &SceneDocument,
    ) {
        if let Some(existing) = self.scenes.get(&slot_id) {
            if existing.version == version {
                return;
            }
        }
        let mut gpu_parts = Vec::with_capacity(doc.parts.len());
        for part in &doc.parts {
            let verts: Vec<GpuMeshVertex> = part
                .positions
                .iter()
                .enumerate()
                .map(|(i, &p)| GpuMeshVertex {
                    pos: p,
                    normal: part.normals.get(i).copied().unwrap_or([0.0, 0.0, 1.0]),
                    color: part.colors.get(i).copied().unwrap_or(part.default_color),
                })
                .collect();

            let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("zen3d_part_vb"),
                contents: bytemuck::cast_slice(&verts),
                usage: wgpu::BufferUsages::VERTEX,
            });
            let ibuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("zen3d_part_ib"),
                contents: bytemuck::cast_slice(&part.indices),
                usage: wgpu::BufferUsages::INDEX,
            });

            // 合并该零件全部拓扑棱边折线为 LineList
            let mut edge_verts = Vec::with_capacity(part.edge_segment_count() * 2);
            for edge in &part.edges {
                for seg in edge.points.windows(2) {
                    edge_verts.push(GpuLineVertex {
                        pos: seg[0],
                        color: [1.0, 1.0, 1.0, 1.0],
                    });
                    edge_verts.push(GpuLineVertex {
                        pos: seg[1],
                        color: [1.0, 1.0, 1.0, 1.0],
                    });
                }
            }
            let (edge_vbuf, edge_vertex_count) = if !edge_verts.is_empty() {
                let b = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("zen3d_edge_vb"),
                    contents: bytemuck::cast_slice(&edge_verts),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                (Some(b), edge_verts.len() as u32)
            } else {
                (None, 0)
            };

            gpu_parts.push(PartGpuMesh {
                vbuf,
                ibuf,
                index_count: part.indices.len() as u32,
                edge_vbuf,
                edge_vertex_count,
            });
        }
        self.scenes.insert(
            slot_id,
            SceneGpuCache {
                version,
                parts: gpu_parts,
            },
        );
    }

    fn ensure_target(&mut self, device: &wgpu::Device, slot_id: u64, width: u32, height: u32) {
        let width = width.clamp(16, 4096);
        let height = height.clamp(16, 4096);
        if let Some(t) = self.targets.get(&slot_id) {
            if t.width == width && t.height == height {
                return;
            }
        }
        let color_format = wgpu::TextureFormat::Rgba8Unorm;
        let extent = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let msaa_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("zen3d_msaa_color"),
            size: extent,
            mip_level_count: 1,
            sample_count: MSAA_SAMPLES,
            dimension: wgpu::TextureDimension::D2,
            format: color_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let resolve_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("zen3d_resolve_color"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: color_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("zen3d_depth_stencil"),
            size: extent,
            mip_level_count: 1,
            sample_count: MSAA_SAMPLES,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth24PlusStencil8,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let msaa_view = msaa_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let resolve_view = resolve_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let depth_stencil_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let blit_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("zen3d_blit_bg"),
            layout: &self.blit_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&resolve_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.blit_sampler),
                },
            ],
        });

        self.targets.insert(
            slot_id,
            ViewportRenderTarget {
                width,
                height,
                msaa_view,
                resolve_tex,
                resolve_view,
                depth_stencil_view,
                blit_bind_group,
            },
        );
    }

    /// 渲染指定槽位至其内部 4xMSAA Resolve 纹理（供 egui 回调 prepare 阶段及离屏导出共用）
    pub fn render_slot(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        slot_id: u64,
        doc_version: u64,
        doc: &SceneDocument,
        camera: &OrbitCamera,
        width_px: u32,
        height_px: u32,
        params: &ViewportRenderParams,
    ) {
        self.ensure_scene_uploaded(device, slot_id, doc_version, doc);
        self.ensure_target(device, slot_id, width_px, height_px);

        let target = self.targets.get(&slot_id).unwrap();
        let aspect = target.width as f32 / target.height.max(1) as f32;
        let vp = camera.view_proj_matrix(aspect);
        let eye = camera.eye_position();
        let clip_eq = params
            .clip
            .plane_equation(&doc.bounds)
            .unwrap_or([0.0, 0.0, 0.0, 0.0]);

        let (bg_top, bg_bottom) = if params.dark_theme {
            ([0.075, 0.094, 0.130, 1.0], [0.047, 0.058, 0.082, 1.0])
        } else {
            ([0.935, 0.952, 0.975, 1.0], [0.855, 0.885, 0.925, 1.0])
        };

        let frame_u = FrameUniform {
            view_proj: vp.to_cols_array_2d(),
            eye_pos: [eye.x, eye.y, eye.z, 1.0],
            clip_plane: clip_eq,
            flags: [
                if params.dark_theme { 1.0 } else { 0.0 },
                if params.style == RenderStyle::XRay { 1.0 } else { 0.0 },
                if params.transparent_bg { 1.0 } else { 0.0 },
                params.shading.shader_flag(),
            ],
            bg_top,
            bg_bottom,
        };
        let frame_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("zen3d_frame_u"),
            contents: bytemuck::bytes_of(&frame_u),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let frame_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("zen3d_frame_bg"),
            layout: &self.frame_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_buf.as_entire_binding(),
            }],
        });

        // 预先构建全部可见零件实例的 ObjectUniform 与 BindGroup
        struct DrawInstance {
            node_id: usize,
            part_index: usize,
            transparent: bool,
            solid_bg: wgpu::BindGroup,
            edge_bg: wgpu::BindGroup,
        }

        let edge_base_color = if params.style == RenderStyle::Wireframe {
            if params.dark_theme {
                [0.74, 0.84, 0.96, 0.92]
            } else {
                [0.14, 0.22, 0.34, 0.92]
            }
        } else if params.dark_theme {
            [0.08, 0.11, 0.16, 0.78]
        } else {
            [0.12, 0.17, 0.24, 0.72]
        };

        let mut instances = Vec::new();
        for node in &doc.nodes {
            let Some(pidx) = node.part_index else {
                continue;
            };
            if !doc.is_node_effectively_visible(node.id) {
                continue;
            }
            let model_m = doc.effective_node_transform(node.id, params.explode_factor);
            let is_sel = params.selected_node == Some(node.id);
            let opacity = node.opacity.clamp(0.08, 1.0);
            let transparent = params.style == RenderStyle::XRay || opacity < 0.99;

            let solid_u = ObjectUniform {
                model: model_m.to_cols_array_2d(),
                tint: [1.0, 1.0, 1.0, opacity],
                extra: [if is_sel { 0.85 } else { 0.0 }, 0.0, if is_sel { 1.0 } else { 0.0 }, 0.0],
            };
            let solid_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("zen3d_obj_u"),
                contents: bytemuck::bytes_of(&solid_u),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let solid_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("zen3d_obj_bg"),
                layout: &self.object_bgl,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: solid_buf.as_entire_binding(),
                }],
            });

            let edge_tint = if is_sel {
                [0.18, 0.55, 1.0, 1.0]
            } else {
                edge_base_color
            };
            let edge_u = ObjectUniform {
                model: model_m.to_cols_array_2d(),
                tint: edge_tint,
                extra: [0.0, 1.0, 0.0, 0.0], // extra.y = 1.0 使棱边也受剖切平面裁剪
            };
            let edge_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("zen3d_edge_u"),
                contents: bytemuck::bytes_of(&edge_u),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let edge_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("zen3d_edge_bg"),
                layout: &self.object_bgl,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: edge_buf.as_entire_binding(),
                }],
            });

            instances.push(DrawInstance {
                node_id: node.id,
                part_index: pidx,
                transparent,
                solid_bg,
                edge_bg,
            });
        }

        // 地面参考网格 + 包络线框 + 3D 测量叠加线（不参与剖切裁剪）
        let mut world_lines = Vec::new();
        if params.show_grid && !params.transparent_bg {
            append_ground_grid(&mut world_lines, &doc.bounds, params.dark_theme);
        }
        if params.show_bounds && doc.bounds.is_valid() {
            let b_col = if params.dark_theme {
                [0.38, 0.72, 1.0, 0.85]
            } else {
                [0.15, 0.42, 0.90, 0.85]
            };
            append_aabb_lines(&mut world_lines, &doc.bounds, b_col);
        }
        for &(a, b, col) in &params.overlay_lines {
            world_lines.push(GpuLineVertex { pos: a, color: col });
            world_lines.push(GpuLineVertex { pos: b, color: col });
        }

        let world_line_vb = (!world_lines.is_empty()).then(|| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("zen3d_world_lines_vb"),
                contents: bytemuck::cast_slice(&world_lines),
                usage: wgpu::BufferUsages::VERTEX,
            })
        });
        let identity_u = ObjectUniform {
            model: Mat4::IDENTITY.to_cols_array_2d(),
            tint: [1.0, 1.0, 1.0, 1.0],
            extra: [0.0, 0.0, 0.0, 0.0], // 不受剖切面裁剪
        };
        let identity_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("zen3d_id_u"),
            contents: bytemuck::bytes_of(&identity_u),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let identity_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("zen3d_id_bg"),
            layout: &self.object_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: identity_buf.as_entire_binding(),
            }],
        });

        // 剖切封盖大四边形
        let cap_vb = if params.clip.enabled
            && params.clip.show_cap
            && params.style != RenderStyle::Wireframe
            && doc.bounds.is_valid()
        {
            params
                .clip
                .plane_equation(&doc.bounds)
                .map(|eq| build_clip_cap_quad(device, &doc.bounds, eq))
        } else {
            None
        };

        // 若单选了某个面，额外创建高亮面 uniform
        let face_hl_bg = params.selected_face.and_then(|(nid, _)| {
            let m = doc.effective_node_transform(nid, params.explode_factor);
            let u = ObjectUniform {
                model: m.to_cols_array_2d(),
                tint: [1.0, 1.0, 1.0, 1.0],
                extra: [1.0, 0.0, 1.0, 0.0],
            };
            let b = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("zen3d_face_hl_u"),
                contents: bytemuck::bytes_of(&u),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("zen3d_face_hl_bg"),
                layout: &self.object_bgl,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: b.as_entire_binding(),
                }],
            }))
        });

        let scene_gpu = self.scenes.get(&slot_id);
        let clear_alpha = if params.transparent_bg { 0.0 } else { 1.0 };

        let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("zen3d_main_3d_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.msaa_view,
                depth_slice: None,
                resolve_target: Some(&target.resolve_view),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: clear_alpha,
                    }),
                    store: wgpu::StoreOp::Discard,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &target.depth_stencil_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0),
                    store: wgpu::StoreOp::Discard,
                }),
            }),
            occlusion_query_set: None,
            timestamp_writes: None,
            multiview_mask: None,
        });

        // 1. 渐变背景
        rpass.set_pipeline(&self.bg_pipeline);
        rpass.set_bind_group(0, &frame_bg, &[]);
        rpass.draw(0..3, 0..1);

        // 2. 地面网格与世界参考线
        if let Some(ref vb) = world_line_vb {
            rpass.set_pipeline(&self.line_pipeline);
            rpass.set_bind_group(0, &frame_bg, &[]);
            rpass.set_bind_group(1, &identity_bg, &[]);
            rpass.set_vertex_buffer(0, vb.slice(..));
            rpass.draw(0..world_lines.len() as u32, 0..1);
        }

        if let Some(sg) = scene_gpu {
            // 3. 实体三角形渲染（先不透明）
            if params.style != RenderStyle::Wireframe {
                rpass.set_pipeline(&self.mesh_opaque_pipeline);
                rpass.set_bind_group(0, &frame_bg, &[]);
                for inst in &instances {
                    if inst.transparent {
                        continue;
                    }
                    let Some(pm) = sg.parts.get(inst.part_index) else {
                        continue;
                    };
                    if pm.index_count == 0 {
                        continue;
                    }
                    rpass.set_bind_group(1, &inst.solid_bg, &[]);
                    rpass.set_vertex_buffer(0, pm.vbuf.slice(..));
                    rpass.set_index_buffer(pm.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                    rpass.draw_indexed(0..pm.index_count, 0, 0..1);
                }

                // 3b. 单选面高亮叠加
                if let (Some((sel_nid, sel_fidx)), Some(hl_bg)) = (params.selected_face, &face_hl_bg)
                {
                    if let Some(inst) = instances.iter().find(|i| i.node_id == sel_nid) {
                        if let (Some(part), Some(pm)) =
                            (doc.parts.get(inst.part_index), sg.parts.get(inst.part_index))
                        {
                            if let Some(face) = part.faces.get(sel_fidx) {
                                let start = face.tri_start * 3;
                                let end = (start + face.tri_count * 3).min(pm.index_count);
                                if end > start {
                                    rpass.set_bind_group(1, hl_bg, &[]);
                                    rpass.set_vertex_buffer(0, pm.vbuf.slice(..));
                                    rpass.set_index_buffer(
                                        pm.ibuf.slice(..),
                                        wgpu::IndexFormat::Uint32,
                                    );
                                    rpass.draw_indexed(start..end, 0, 0..1);
                                }
                            }
                        }
                    }
                }

                // 4. Stencil 实心剖切封盖（仅对开启剖切且存在实心件生效）
                if let Some(ref c_vb) = cap_vb {
                    rpass.set_pipeline(&self.stencil_cap_mask_pipeline);
                    rpass.set_bind_group(0, &frame_bg, &[]);
                    for inst in &instances {
                        if inst.transparent {
                            continue;
                        }
                        let Some(pm) = sg.parts.get(inst.part_index) else {
                            continue;
                        };
                        if pm.index_count == 0 {
                            continue;
                        }
                        rpass.set_bind_group(1, &inst.solid_bg, &[]);
                        rpass.set_vertex_buffer(0, pm.vbuf.slice(..));
                        rpass.set_index_buffer(pm.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                        rpass.draw_indexed(0..pm.index_count, 0, 0..1);
                    }

                    rpass.set_pipeline(&self.cap_fill_pipeline);
                    rpass.set_bind_group(0, &frame_bg, &[]);
                    rpass.set_stencil_reference(0);
                    rpass.set_vertex_buffer(0, c_vb.slice(..));
                    rpass.draw(0..6, 0..1);
                }

                // 5. 半透明 / X-Ray 零件后渲染
                let has_alpha = instances.iter().any(|i| i.transparent);
                if has_alpha {
                    rpass.set_pipeline(&self.mesh_alpha_pipeline);
                    rpass.set_bind_group(0, &frame_bg, &[]);
                    for inst in &instances {
                        if !inst.transparent {
                            continue;
                        }
                        let Some(pm) = sg.parts.get(inst.part_index) else {
                            continue;
                        };
                        if pm.index_count == 0 {
                            continue;
                        }
                        rpass.set_bind_group(1, &inst.solid_bg, &[]);
                        rpass.set_vertex_buffer(0, pm.vbuf.slice(..));
                        rpass.set_index_buffer(pm.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                        rpass.draw_indexed(0..pm.index_count, 0, 0..1);
                    }
                }
            }

            // 6. 拓扑轮廓边线渲染（实体+边线 / 线框 / X-Ray 均显示清晰 CAD 边线）
            if params.style != RenderStyle::Shaded {
                rpass.set_pipeline(&self.line_pipeline);
                rpass.set_bind_group(0, &frame_bg, &[]);
                for inst in &instances {
                    let Some(pm) = sg.parts.get(inst.part_index) else {
                        continue;
                    };
                    let Some(ref evb) = pm.edge_vbuf else {
                        continue;
                    };
                    if pm.edge_vertex_count == 0 {
                        continue;
                    }
                    rpass.set_bind_group(1, &inst.edge_bg, &[]);
                    rpass.set_vertex_buffer(0, evb.slice(..));
                    rpass.draw(0..pm.edge_vertex_count, 0..1);
                }
            }
        }
    }

    /// 在 egui_wgpu CallbackTrait::paint 中将对应槽位的 3D Resolve 纹理精确贴入目标物理像素矩形
    pub fn blit_slot_to_pass(
        &self,
        render_pass: &mut wgpu::RenderPass<'_>,
        slot_id: u64,
        rect_px: [f32; 4],
        target_px: [u32; 2],
    ) {
        let Some(target) = self.targets.get(&slot_id) else {
            return;
        };
        let x = rect_px[0].max(0.0).min(target_px[0] as f32);
        let y = rect_px[1].max(0.0).min(target_px[1] as f32);
        let w = rect_px[2].max(1.0).min((target_px[0] as f32 - x).max(1.0));
        let h = rect_px[3].max(1.0).min((target_px[1] as f32 - y).max(1.0));

        render_pass.set_viewport(x, y, w, h, 0.0, 1.0);
        render_pass.set_scissor_rect(
            x.floor() as u32,
            y.floor() as u32,
            (w.ceil() as u32).min(target_px[0].saturating_sub(x.floor() as u32)),
            (h.ceil() as u32).min(target_px[1].saturating_sub(y.floor() as u32)),
        );
        render_pass.set_pipeline(&self.blit_pipeline);
        render_pass.set_bind_group(0, &target.blit_bind_group, &[]);
        render_pass.draw(0..3, 0..1);
    }

    /// 供离屏高清截图读取指定槽位的 resolve 纹理
    pub(crate) fn slot_resolve_texture(&self, slot_id: u64) -> Option<(&wgpu::Texture, u32, u32)> {
        self.targets
            .get(&slot_id)
            .map(|t| (&t.resolve_tex, t.width, t.height))
    }
}

/// 生成与模型尺寸自适应的精致工程地面参考网格（XY 平面，置于模型最低 Z 处）
fn append_ground_grid(out: &mut Vec<GpuLineVertex>, bounds: &Aabb, dark: bool) {
    let (cx, cy, z, span) = if bounds.is_valid() {
        let c = bounds.center();
        let d = bounds.diagonal().max(20.0);
        (c.x, c.y, bounds.min[2] - d * 0.002, d * 1.15)
    } else {
        (0.0, 0.0, 0.0, 160.0)
    };

    // 选择整洁的 10^n 网格步长
    let raw_step = span / 10.0;
    let exp = raw_step.log10().floor();
    let base = 10.0_f32.powf(exp);
    let step = if raw_step / base > 5.0 {
        base * 5.0
    } else if raw_step / base > 2.0 {
        base * 2.0
    } else {
        base
    };
    let half_n = 10i32;
    let gx0 = (cx / step).round() * step;
    let gy0 = (cy / step).round() * step;
    let extent = step * half_n as f32;

    let minor = if dark {
        [0.45, 0.54, 0.68, 0.16]
    } else {
        [0.36, 0.45, 0.58, 0.16]
    };
    let major = if dark {
        [0.52, 0.64, 0.80, 0.30]
    } else {
        [0.28, 0.38, 0.52, 0.28]
    };

    for i in -half_n..=half_n {
        let col = if i % 5 == 0 { major } else { minor };
        let x = gx0 + i as f32 * step;
        out.push(GpuLineVertex { pos: [x, gy0 - extent, z], color: col });
        out.push(GpuLineVertex { pos: [x, gy0 + extent, z], color: col });

        let y = gy0 + i as f32 * step;
        out.push(GpuLineVertex { pos: [gx0 - extent, y, z], color: col });
        out.push(GpuLineVertex { pos: [gx0 + extent, y, z], color: col });
    }

    // 精致 X/Y 局部中心轴微标线（淡红/淡绿）
    let axis_len = step * 3.0;
    out.push(GpuLineVertex { pos: [gx0, gy0, z + 0.02], color: [0.92, 0.32, 0.32, 0.62] });
    out.push(GpuLineVertex { pos: [gx0 + axis_len, gy0, z + 0.02], color: [0.92, 0.32, 0.32, 0.62] });
    out.push(GpuLineVertex { pos: [gx0, gy0, z + 0.02], color: [0.22, 0.78, 0.45, 0.62] });
    out.push(GpuLineVertex { pos: [gx0, gy0 + axis_len, z + 0.02], color: [0.22, 0.78, 0.45, 0.62] });
}

fn append_aabb_lines(out: &mut Vec<GpuLineVertex>, b: &Aabb, color: [f32; 4]) {
    let [x0, y0, z0] = b.min;
    let [x1, y1, z1] = b.max;
    let c = [
        [x0, y0, z0],
        [x1, y0, z0],
        [x1, y1, z0],
        [x0, y1, z0],
        [x0, y0, z1],
        [x1, y0, z1],
        [x1, y1, z1],
        [x0, y1, z1],
    ];
    let pairs = [
        (0, 1), (1, 2), (2, 3), (3, 0),
        (4, 5), (5, 6), (6, 7), (7, 4),
        (0, 4), (1, 5), (2, 6), (3, 7),
    ];
    for (i, j) in pairs {
        out.push(GpuLineVertex { pos: c[i], color });
        out.push(GpuLineVertex { pos: c[j], color });
    }
}

/// 生成覆盖整个场景的剖切平面大四边形顶点缓冲
fn build_clip_cap_quad(device: &wgpu::Device, bounds: &Aabb, eq: [f32; 4]) -> wgpu::Buffer {
    let n = Vec3::new(eq[0], eq[1], eq[2]).normalize_or_zero();
    let d = eq[3];
    let center = bounds.center();
    // 把包围盒中心投影到剖切平面上
    let signed = center.dot(n) + d;
    let p_on_plane = center - n * signed;

    let helper = if n.z.abs() < 0.9 { Vec3::Z } else { Vec3::X };
    let u = n.cross(helper).normalize();
    let v = n.cross(u).normalize();
    let half = bounds.diagonal().max(50.0) * 1.5;

    let p0 = (p_on_plane - u * half - v * half).to_array();
    let p1 = (p_on_plane + u * half - v * half).to_array();
    let p2 = (p_on_plane + u * half + v * half).to_array();
    let p3 = (p_on_plane - u * half + v * half).to_array();
    let col = [1.0, 1.0, 1.0, 1.0];

    let verts = [
        GpuLineVertex { pos: p0, color: col },
        GpuLineVertex { pos: p1, color: col },
        GpuLineVertex { pos: p2, color: col },
        GpuLineVertex { pos: p0, color: col },
        GpuLineVertex { pos: p2, color: col },
        GpuLineVertex { pos: p3, color: col },
    ];
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("zen3d_cap_quad_vb"),
        contents: bytemuck::cast_slice(&verts),
        usage: wgpu::BufferUsages::VERTEX,
    })
}
