use std::collections::BTreeMap;

use anim_core::{evaluate_morph_weights, AttachedProp, LayerStack, Model, SkinnedVertex};
use bytemuck::{Pod, Zeroable};
use eframe::egui_wgpu::wgpu;
use eframe::egui_wgpu::wgpu::util::DeviceExt;
use glam::{Mat4, Vec3};

const MSAA_SAMPLES: u32 = 4;

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct SceneUniforms {
    view_proj: [[f32; 4]; 4],
    camera_pos: [f32; 4],
    flags: [f32; 4],
    tint_color: [f32; 4],
    flags2: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct MaterialUniforms {
    base_color: [f32; 4],
    flags: [f32; 4],
    emissive: [f32; 4],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShadingMode {
    #[default]
    Pbr,
    MatCap,
    Clay,
}

impl ShadingMode {
    pub fn as_f32(self) -> f32 {
        match self {
            Self::Pbr => 0.0,
            Self::MatCap => 1.0,
            Self::Clay => 2.0,
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct LineUniforms {
    view_proj: [[f32; 4]; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct LineVertex {
    pub position: [f32; 3],
    pub color: [f32; 4],
}

/// Adds what a capture asked for to `opts`: the overlay's lines, and the skeleton at each of
/// its ghost times.
pub fn apply_capture_overlay(opts: &mut RenderOptions, overlay: &anim_core::CaptureOverlay, skel: &anim_core::Skeleton, stack: Option<&anim_core::LayerStack>, props: &[AttachedProp], clip: Option<usize>) {
    opts.overlay_lines.extend(overlay.lines.iter().map(|l| LineVertex { position: [l[0], l[1], l[2]], color: [l[3], l[4], l[5], l[6]] }));
    for &t in stack.iter().flat_map(|_| &overlay.ghost_times) {
        let pose = stack.unwrap().evaluate(skel, t);
        // White would vanish on the light background of a silhouette.
        let color = if opts.silhouette { [0.35, 0.35, 0.4, 0.6] } else { [0.95, 0.95, 0.95, 0.45] };
        let sockets = skel.compute_world_matrices(&pose);
        if !props.is_empty() {
            opts.ghost_props.push((prop_skins(&sockets, props, clip, t), color));
        }
        opts.ghost_poses.push((sockets, color));
    }
}

pub struct RenderOptions {
    pub show_mesh: bool,
    pub show_bones: bool,
    pub show_grid: bool,
    pub silhouette: bool,
    pub selected_bone: Option<usize>,
    pub selected_bones: Vec<usize>,
    pub all_bones_selected: bool,
    pub ghost_poses: Vec<(Vec<Mat4>, [f32; 4])>,
    pub ghost_meshes: Vec<(Vec<Mat4>, [f32; 4])>,
    pub ghost_props: Vec<(PropSkins, [f32; 4])>,
    pub ghost_bone_filter: Option<Vec<usize>>,
    pub motion_trail: Vec<Vec<Vec3>>,
    /// Lines a capture asked for: paths, the weapon at other moments, the enemy's place.
    pub overlay_lines: Vec<LineVertex>,
    /// One per uploaded prop, in upload order; `None` hides it.
    pub prop_skins: PropSkins,
    /// Weight painting: colour the mesh by this bone's skin weight instead of its material.
    pub weight_bone: Option<usize>,
    /// Viewport shading style (PBR / Studio MatCap / Neutral Clay).
    pub shading_mode: ShadingMode,
    /// Project a soft planar floor contact shadow under character and props.
    pub show_floor_shadow: bool,
    /// Overlay mesh triangle edges in depth-tested wireframe.
    pub show_wireframe: bool,
    /// Use Dual Quaternion Skinning in the vertex shader to prevent twist candy-wrapping.
    pub use_dqs: bool,
    /// Height of the ground plane for contact shadow & ground AO.
    pub floor_y: f32,
    /// Bones whose cross and line the viewport draws; `None` (captures, snapshots) draws every bone.
    pub visible_bones: Option<Vec<bool>>,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            show_mesh: true,
            show_bones: true,
            show_grid: true,
            silhouette: false,
            selected_bone: None,
            selected_bones: Vec::new(),
            all_bones_selected: false,
            ghost_poses: Vec::new(),
            ghost_meshes: Vec::new(),
            ghost_props: Vec::new(),
            ghost_bone_filter: None,
            motion_trail: Vec::new(),
            overlay_lines: Vec::new(),
            prop_skins: Vec::new(),
            weight_bone: None,
            shading_mode: ShadingMode::Pbr,
            show_floor_shadow: true,
            show_wireframe: false,
            use_dqs: false,
            floor_y: 0.0,
            visible_bones: None,
        }
    }
}

struct GpuPrimitive {
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    index_count: u32,
    material_index: Option<usize>,
}

struct GpuMaterial {
    bind_group: wgpu::BindGroup,
}

struct GpuModel {
    primitives: Vec<GpuPrimitive>,
    materials: Vec<GpuMaterial>,
    skin_buffer: wgpu::Buffer,
    mesh_bind_group: wgpu::BindGroup,
    bone_count: usize,
}

pub struct ViewportRenderer {
    width: u32,
    height: u32,
    msaa_color_tex: wgpu::Texture,
    msaa_color_view: wgpu::TextureView,
    color_tex: wgpu::Texture,
    color_view: wgpu::TextureView,
    depth_tex: wgpu::Texture,
    depth_view: wgpu::TextureView,

    mesh_pipeline: wgpu::RenderPipeline,
    ghost_mesh_pipeline: wgpu::RenderPipeline,
    shadow_mesh_pipeline: wgpu::RenderPipeline,
    line_depth_pipeline: wgpu::RenderPipeline,
    line_xray_pipeline: wgpu::RenderPipeline,

    mesh_uniform_buffer: wgpu::Buffer,
    prop_uniform_buffer: wgpu::Buffer,
    prop_shadow_buffer: wgpu::Buffer,
    shadow_uniform_buffer: wgpu::Buffer,
    mesh_group0_layout: wgpu::BindGroupLayout,
    tex_group1_layout: wgpu::BindGroupLayout,
    default_sampler: wgpu::Sampler,
    fallback_tex_bind_group: wgpu::BindGroup,

    line_uniform_buffer: wgpu::Buffer,
    line_bind_group: wgpu::BindGroup,
    grid_vb: wgpu::Buffer,
    grid_vertex_count: u32,

    gpu_model: Option<GpuModel>,
    /// The expression that is in the vertex buffers now, by morph name.
    shown_morphs: BTreeMap<String, f32>,
    prop_gpus: Vec<GpuModel>,
}

impl ViewportRenderer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, width: u32, height: u32) -> Self {
        let max_dim = device.limits().max_texture_dimension_2d;
        let width = width.clamp(1, max_dim);
        let height = height.clamp(1, max_dim);
        let (msaa_color_tex, msaa_color_view, color_tex, color_view, depth_tex, depth_view) =
            create_offscreen_targets(device, width, height);

        let mesh_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("skinned_mesh_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/skinned_mesh.wgsl").into()),
        });
        let line_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("lines_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/lines.wgsl").into()),
        });

        let mesh_group0_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("mesh_group0_layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::VERTEX,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });

        let tex_group1_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("tex_group1_layout"),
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
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });

        let mesh_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("mesh_pipeline_layout"),
                bind_group_layouts: &[Some(&mesh_group0_layout), Some(&tex_group1_layout)],
                immediate_size: 0,
            });

        let mesh_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("skinned_mesh_pipeline"),
            layout: Some(&mesh_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &mesh_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<SkinnedVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x3,
                        1 => Float32x3,
                        2 => Float32x2,
                        3 => Uint32x4,
                        4 => Float32x4,
                    ],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &mesh_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: MSAA_SAMPLES,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            multiview_mask: None,
            cache: None,
        });

        let ghost_mesh_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ghost_skinned_mesh_pipeline"),
            layout: Some(&mesh_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &mesh_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<SkinnedVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x3,
                        1 => Float32x3,
                        2 => Float32x2,
                        3 => Uint32x4,
                        4 => Float32x4,
                    ],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &mesh_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(wgpu::Face::Back),
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: MSAA_SAMPLES,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            multiview_mask: None,
            cache: None,
        });

        let shadow_mesh_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow_skinned_mesh_pipeline"),
            layout: Some(&mesh_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &mesh_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<SkinnedVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x3,
                        1 => Float32x3,
                        2 => Float32x2,
                        3 => Uint32x4,
                        4 => Float32x4,
                    ],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &mesh_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: MSAA_SAMPLES,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            multiview_mask: None,
            cache: None,
        });

        let line_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("line_group_layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });

        let line_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("line_pipeline_layout"),
                bind_group_layouts: &[Some(&line_group_layout)],
                immediate_size: 0,
            });

        let make_line_pipeline = |label: &str, depth_compare: wgpu::CompareFunction, depth_write: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&line_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &line_shader,
                    entry_point: Some("vs_main"),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<LineVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![
                            0 => Float32x3,
                            1 => Float32x4,
                        ],
                    })],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &line_shader,
                    entry_point: Some("fs_main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba8Unorm,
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
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(depth_write),
                    depth_compare: Some(depth_compare),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: MSAA_SAMPLES,
                    mask: !0,
                    alpha_to_coverage_enabled: false,
                },
                multiview_mask: None,
                cache: None,
            })
        };

        let line_depth_pipeline =
            make_line_pipeline("line_depth_pipeline", wgpu::CompareFunction::LessEqual, true);
        let line_xray_pipeline =
            make_line_pipeline("line_xray_pipeline", wgpu::CompareFunction::Always, false);

        let mesh_uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh_uniform_buffer"),
            contents: bytemuck::bytes_of(&SceneUniforms {
                view_proj: Mat4::IDENTITY.to_cols_array_2d(),
                camera_pos: [0.0, 1.0, 3.0, 1.0],
                flags: [0.0; 4],
                tint_color: [1.0, 1.0, 1.0, 1.0],
                flags2: [0.0; 4],
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        // DQS preserves only uniform scale. Prop axes can be resized independently,
        // so prop meshes and their shadows use matrix skinning, like prop ghosts.
        let prop_buffer = |label| device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: mesh_uniform_buffer.size(),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let prop_uniform_buffer = prop_buffer("prop_uniform");
        let prop_shadow_buffer = prop_buffer("prop_shadow");

        let shadow_uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("shadow_uniform_buffer"),
            contents: bytemuck::bytes_of(&SceneUniforms {
                view_proj: Mat4::IDENTITY.to_cols_array_2d(),
                camera_pos: [0.0, 1.0, 3.0, 1.0],
                flags: [0.0; 4],
                tint_color: [0.0, 0.0, 0.0, 0.45],
                flags2: [0.0, 0.0, 0.0, 1.0],
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let line_uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("line_uniform_buffer"),
            contents: bytemuck::bytes_of(&LineUniforms {
                view_proj: Mat4::IDENTITY.to_cols_array_2d(),
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let line_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("line_bind_group"),
            layout: &line_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: line_uniform_buffer.as_entire_binding(),
            }],
        });

        let default_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("default_sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let fallback_tex_bind_group = create_material_bind_group(
            device,
            queue,
            &tex_group1_layout,
            &default_sampler,
            1,
            1,
            &[255, 255, 255, 255],
            [0.78, 0.78, 0.80, 1.0],
            false,
            0.0,
            0.55,
            [0.0; 3],
            0.0,
        );

        let grid_verts = build_grid_vertices(5, 0.5);
        let grid_vertex_count = grid_verts.len() as u32;
        let grid_vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("grid_vb"),
            contents: bytemuck::cast_slice(&grid_verts),
            usage: wgpu::BufferUsages::VERTEX,
        });

        Self {
            width,
            height,
            msaa_color_tex,
            msaa_color_view,
            color_tex,
            color_view,
            depth_tex,
            depth_view,
            mesh_pipeline,
            ghost_mesh_pipeline,
            shadow_mesh_pipeline,
            line_depth_pipeline,
            line_xray_pipeline,
            mesh_uniform_buffer,
            prop_uniform_buffer,
            prop_shadow_buffer,
            shadow_uniform_buffer,
            mesh_group0_layout,
            tex_group1_layout,
            default_sampler,
            fallback_tex_bind_group,
            line_uniform_buffer,
            line_bind_group,
            grid_vb,
            grid_vertex_count,
            gpu_model: None,
            shown_morphs: BTreeMap::new(),
            prop_gpus: Vec::new(),
        }
    }

    pub fn color_view(&self) -> &wgpu::TextureView {
        &self.color_view
    }

    /// Resizes offscreen color & depth targets if dimensions changed. Returns true if recreated.
    pub fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) -> bool {
        // A viewport wider than the GPU's texture limit (8K on a big high-DPI screen) would panic.
        let max_dim = device.limits().max_texture_dimension_2d;
        let width = width.clamp(1, max_dim);
        let height = height.clamp(1, max_dim);
        if width == self.width && height == self.height {
            return false;
        }
        let (mct, mcv, ct, cv, dt, dv) = create_offscreen_targets(device, width, height);
        self.width = width;
        self.height = height;
        self.msaa_color_tex = mct;
        self.msaa_color_view = mcv;
        self.color_tex = ct;
        self.color_view = cv;
        self.depth_tex = dt;
        self.depth_view = dv;
        true
    }

    fn build_gpu_model(&self, device: &wgpu::Device, queue: &wgpu::Queue, model: &Model, uniform: &wgpu::Buffer) -> GpuModel {
        let primitives = model
            .primitives
            .iter()
            .filter(|p| !p.vertices.is_empty() && !p.indices.is_empty())
            .map(|p| {
                let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(&p.name),
                    contents: bytemuck::cast_slice(&p.vertices),
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                });
                let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(&p.name),
                    contents: bytemuck::cast_slice(&p.indices),
                    usage: wgpu::BufferUsages::INDEX,
                });
                GpuPrimitive {
                    vertex_buffer,
                    index_buffer,
                    index_count: p.indices.len() as u32,
                    material_index: p.material_index,
                }
            })
            .collect();

        let materials = model
            .materials
            .iter()
            .map(|m| {
                let bind_group = if let Some(tex) = &m.base_color_texture {
                    create_material_bind_group(
                        device,
                        queue,
                        &self.tex_group1_layout,
                        &self.default_sampler,
                        tex.width,
                        tex.height,
                        &tex.rgba,
                        m.base_color,
                        true,
                        m.metallic,
                        m.roughness,
                        m.emissive,
                        m.alpha_cutoff,
                    )
                } else {
                    create_material_bind_group(
                        device,
                        queue,
                        &self.tex_group1_layout,
                        &self.default_sampler,
                        1,
                        1,
                        &[255, 255, 255, 255],
                        m.base_color,
                        false,
                        m.metallic,
                        m.roughness,
                        m.emissive,
                        m.alpha_cutoff,
                    )
                };
                GpuMaterial { bind_group }
            })
            .collect();

        let bone_count = model.skeleton.bones.len().max(1);
        let init_mats = vec![Mat4::IDENTITY.to_cols_array_2d(); bone_count];
        let skin_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("skin_matrices"),
            contents: bytemuck::cast_slice(&init_mats),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        });

        let mesh_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mesh_group0_bind_group"),
            layout: &self.mesh_group0_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: skin_buffer.as_entire_binding(),
                },
            ],
        });

        GpuModel {
            primitives,
            materials,
            skin_buffer,
            mesh_bind_group,
            bone_count,
        }
    }

    pub fn clear_model(&mut self) {
        self.gpu_model = None;
        self.shown_morphs.clear();
    }

    pub fn upload_model(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, model: &Model) {
        self.gpu_model = Some(self.build_gpu_model(device, queue, model, &self.mesh_uniform_buffer));
        self.shown_morphs.clear();
    }

    /// Rewrites vertex data in place (weight painting) without re-uploading textures.
    pub fn update_vertices(&mut self, queue: &wgpu::Queue, model: &Model) {
        self.shown_morphs.clear();
        let Some(gpu) = &self.gpu_model else {
            return;
        };
        // Same filter as `build_gpu_model`, so GPU and CPU primitives line up.
        let prims = model
            .primitives
            .iter()
            .filter(|p| !p.vertices.is_empty() && !p.indices.is_empty());
        for (gp, p) in gpu.primitives.iter().zip(prims) {
            queue.write_buffer(&gp.vertex_buffer, 0, bytemuck::cast_slice(&p.vertices));
        }
    }

    /// Puts the expression `stack` has at `time` on the uploaded `model`. Does nothing when it is there already.
    pub fn show_morphs(&mut self, queue: &wgpu::Queue, model: &Model, stack: Option<&LayerStack>, time: f64) {
        let names = model.morph_target_names();
        let Some(gpu) = self.gpu_model.as_ref().filter(|_| !names.is_empty()) else {
            return;
        };
        let mut weights = stack.map(|s| evaluate_morph_weights(&s.morph_tracks, time)).unwrap_or_default();
        weights.retain(|name, w| *w > 1e-4 && names.contains(name));
        let same = weights.len() == self.shown_morphs.len()
            && weights.iter().all(|(k, w)| self.shown_morphs.get(k).is_some_and(|s| (s - w).abs() < 1e-3));
        if same {
            return;
        }
        let prims = model.primitives.iter().filter(|p| !p.vertices.is_empty() && !p.indices.is_empty());
        for (gp, p) in gpu.primitives.iter().zip(prims).filter(|(_, p)| !p.morph_targets.is_empty()) {
            queue.write_buffer(&gp.vertex_buffer, 0, bytemuck::cast_slice(&p.morphed_vertices(&weights)));
        }
        self.shown_morphs = weights;
    }

    /// Replaces every uploaded prop.
    pub fn upload_props(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, props: &[AttachedProp]) {
        self.prop_gpus = props.iter().map(|p| self.build_gpu_model(device, queue, &p.model, &self.prop_uniform_buffer)).collect();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        view_proj: Mat4,
        camera_pos: Vec3,
        model: Option<&Model>,
        world_mats: &[Mat4],
        skin_mats: &[Mat4],
        opts: &RenderOptions,
    ) {
        let dqs_f = if opts.use_dqs { 1.0 } else { 0.0 };
        let mut scene = SceneUniforms {
            view_proj: view_proj.to_cols_array_2d(),
            camera_pos: [camera_pos.x, camera_pos.y, camera_pos.z, 1.0],
            flags: [
                if opts.silhouette { 1.0 } else { 0.0 },
                0.0,
                if opts.weight_bone.is_some() { 1.0 } else { 0.0 },
                opts.weight_bone.unwrap_or(0) as f32,
            ],
            tint_color: [1.0, 1.0, 1.0, 1.0],
            flags2: [opts.shading_mode.as_f32(), dqs_f, opts.floor_y, 0.0],
        };
        let mut shadow = SceneUniforms {
            view_proj: view_proj.to_cols_array_2d(),
            camera_pos: [camera_pos.x, camera_pos.y, camera_pos.z, 1.0],
            flags: [0.0; 4],
            tint_color: [0.0, 0.0, 0.0, 0.45],
            flags2: [0.0, dqs_f, opts.floor_y, 1.0],
        };
        queue.write_buffer(&self.mesh_uniform_buffer, 0, bytemuck::bytes_of(&scene));
        queue.write_buffer(&self.shadow_uniform_buffer, 0, bytemuck::bytes_of(&shadow));
        if !self.prop_gpus.is_empty() {
            scene.flags2[1] = 0.0;
            shadow.flags2[1] = 0.0;
            queue.write_buffer(&self.prop_uniform_buffer, 0, bytemuck::bytes_of(&scene));
            queue.write_buffer(&self.prop_shadow_buffer, 0, bytemuck::bytes_of(&shadow));
        }
        queue.write_buffer(
            &self.line_uniform_buffer,
            0,
            bytemuck::bytes_of(&LineUniforms {
                view_proj: view_proj.to_cols_array_2d(),
            }),
        );

        if let Some(gpu_model) = &self.gpu_model {
            let mut mats_raw = vec![Mat4::IDENTITY.to_cols_array_2d(); gpu_model.bone_count];
            for (i, m) in skin_mats.iter().enumerate().take(gpu_model.bone_count) {
                mats_raw[i] = m.to_cols_array_2d();
            }
            queue.write_buffer(&gpu_model.skin_buffer, 0, bytemuck::cast_slice(&mats_raw));
        }

        if opts.show_mesh {
            for (prop_gpu, prop_m) in self.prop_gpus.iter().zip(&opts.prop_skins) {
                let Some(prop_m) = prop_m else { continue };
                let prop_mats: Vec<_> = prop_m.iter().take(prop_gpu.bone_count).map(Mat4::to_cols_array_2d).collect();
                queue.write_buffer(&prop_gpu.skin_buffer, 0, bytemuck::cast_slice(&prop_mats));
            }
        }

        let ghost_mesh_bgs: Vec<wgpu::BindGroup> = if opts.show_mesh && !opts.ghost_meshes.is_empty()
        {
            if let Some(gpu_model) = &self.gpu_model {
                opts.ghost_meshes
                    .iter()
                    .map(|(g_skin, g_col)| {
                        let g_uni = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                            label: Some("ghost_scene_uniform"),
                            contents: bytemuck::bytes_of(&SceneUniforms {
                                view_proj: view_proj.to_cols_array_2d(),
                                camera_pos: [camera_pos.x, camera_pos.y, camera_pos.z, 1.0],
                                flags: [0.0, 0.72, 0.0, 0.0],
                                tint_color: *g_col,
                                flags2: [opts.shading_mode.as_f32(), dqs_f, opts.floor_y, 0.0],
                            }),
                            usage: wgpu::BufferUsages::UNIFORM,
                        });
                        let mut g_mats =
                            vec![Mat4::IDENTITY.to_cols_array_2d(); gpu_model.bone_count];
                        for (i, m) in g_skin.iter().enumerate().take(gpu_model.bone_count) {
                            g_mats[i] = m.to_cols_array_2d();
                        }
                        let g_skin_buf =
                            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                                label: Some("ghost_skin_buffer"),
                                contents: bytemuck::cast_slice(&g_mats),
                                usage: wgpu::BufferUsages::STORAGE,
                            });
                        device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("ghost_group0_bind_group"),
                            layout: &self.mesh_group0_layout,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: g_uni.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 1,
                                    resource: g_skin_buf.as_entire_binding(),
                                },
                            ],
                        })
                    })
                    .collect()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

        let ghost_prop_bgs: Vec<(usize, wgpu::BindGroup)> = if opts.show_mesh
            && opts.weight_bone.is_none()
            && !opts.ghost_props.is_empty()
            && !self.prop_gpus.is_empty()
        {
            let mut out = Vec::new();
            for (prop_mats_opt, g_col) in &opts.ghost_props {
                let g_uni = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("ghost_prop_scene_uniform"),
                    contents: bytemuck::bytes_of(&SceneUniforms {
                        view_proj: view_proj.to_cols_array_2d(),
                        camera_pos: [camera_pos.x, camera_pos.y, camera_pos.z, 1.0],
                        flags: [0.0, 0.72, 0.0, 0.0],
                        tint_color: *g_col,
                        flags2: [opts.shading_mode.as_f32(), 0.0, opts.floor_y, 0.0],
                    }),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                for ((prop_idx, prop_gpu), prop_m) in
                    self.prop_gpus.iter().enumerate().zip(prop_mats_opt)
                {
                    let Some(prop_m) = prop_m else { continue };
                    let g_mats: Vec<_> = prop_m.iter().take(prop_gpu.bone_count).map(Mat4::to_cols_array_2d).collect();
                    let g_skin_buf =
                        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                            label: Some("ghost_prop_skin_buffer"),
                            contents: bytemuck::cast_slice(&g_mats),
                            usage: wgpu::BufferUsages::STORAGE,
                        });
                    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("ghost_prop_group0_bind_group"),
                        layout: &self.mesh_group0_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: g_uni.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: g_skin_buf.as_entire_binding(),
                            },
                        ],
                    });
                    out.push((prop_idx, bg));
                }
            }
            out
        } else {
            Vec::new()
        };

        let shadow_model_bg = if opts.show_mesh && opts.show_floor_shadow && opts.weight_bone.is_none() {
            self.gpu_model.as_ref().map(|gm| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("shadow_model_bg"),
                    layout: &self.mesh_group0_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.shadow_uniform_buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: gm.skin_buffer.as_entire_binding(),
                        },
                    ],
                })
            })
        } else {
            None
        };
        let shadow_prop_bgs: Vec<(usize, wgpu::BindGroup)> =
            if opts.show_mesh && opts.show_floor_shadow && opts.weight_bone.is_none() {
                self.prop_gpus
                    .iter()
                    .enumerate()
                    .zip(&opts.prop_skins)
                    .filter_map(|((pi, pg), m)| {
                        m.as_ref()?;
                        Some((
                            pi,
                            device.create_bind_group(&wgpu::BindGroupDescriptor {
                                label: Some("shadow_prop_bg"),
                                layout: &self.mesh_group0_layout,
                                entries: &[
                                    wgpu::BindGroupEntry {
                                        binding: 0,
                                        resource: self.prop_shadow_buffer.as_entire_binding(),
                                    },
                                    wgpu::BindGroupEntry {
                                        binding: 1,
                                        resource: pg.skin_buffer.as_entire_binding(),
                                    },
                                ],
                            }),
                        ))
                    })
                    .collect()
            } else {
                Vec::new()
            };

        let wire_vb = if opts.show_mesh && opts.show_wireframe {
            model.and_then(|m| {
                let verts = build_wireframe_lines(m, skin_mats, &self.shown_morphs);
                if verts.is_empty() {
                    None
                } else {
                    Some((
                        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                            label: Some("wireframe_vb"),
                            contents: bytemuck::cast_slice(&verts),
                            usage: wgpu::BufferUsages::VERTEX,
                        }),
                        verts.len() as u32,
                    ))
                }
            })
        } else {
            None
        };

        let bone_vb = model.and_then(|m| {
            let mut verts = Vec::new();
            for (g_mats, g_col) in &opts.ghost_poses {
                verts.extend(build_bone_lines_colored(
                    m,
                    g_mats,
                    None,
                    &[],
                    *g_col,
                    *g_col,
                    *g_col,
                    opts.ghost_bone_filter.as_deref(),
                    None,
                ));
            }
            verts.extend_from_slice(&opts.overlay_lines);
            for trail in &opts.motion_trail {
                if trail.len() >= 2 {
                    let trail_col = [1.0, 0.78, 0.18, 0.95];
                    for pair in trail.windows(2) {
                        verts.push(LineVertex {
                            position: pair[0].to_array(),
                            color: trail_col,
                        });
                        verts.push(LineVertex {
                            position: pair[1].to_array(),
                            color: trail_col,
                        });
                    }
                }
            }
            if opts.show_bones {
                verts.extend(build_bone_lines(
                    m,
                    world_mats,
                    opts.selected_bone,
                    &opts.selected_bones,
                    opts.all_bones_selected,
                    opts.visible_bones.as_deref(),
                ));
            }
            if verts.is_empty() {
                None
            } else {
                let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("bone_lines_vb"),
                    contents: bytemuck::cast_slice(&verts),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                Some((vb, verts.len() as u32))
            }
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("viewport_render_encoder"),
        });

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("viewport_render_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.msaa_color_view,
                    depth_slice: None,
                    resolve_target: Some(&self.color_view),
                    ops: wgpu::Operations {
                        // A black silhouette needs a light background to stand out.
                        load: wgpu::LoadOp::Clear(if opts.silhouette {
                            wgpu::Color { r: 0.92, g: 0.92, b: 0.94, a: 1.0 }
                        } else {
                            wgpu::Color { r: 30.0 / 255.0, g: 33.0 / 255.0, b: 40.0 / 255.0, a: 1.0 }
                        }),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            if opts.show_grid {
                pass.set_pipeline(&self.line_depth_pipeline);
                pass.set_bind_group(0, &self.line_bind_group, &[]);
                pass.set_vertex_buffer(0, self.grid_vb.slice(..));
                pass.draw(0..self.grid_vertex_count, 0..1);
            }

            if opts.show_mesh {
                // Soft planar floor contact shadows (drawn after grid, before opaque body & props)
                if shadow_model_bg.is_some() || !shadow_prop_bgs.is_empty() {
                    pass.set_pipeline(&self.shadow_mesh_pipeline);
                    if let (Some(gpu_model), Some(s_bg)) = (&self.gpu_model, &shadow_model_bg) {
                        pass.set_bind_group(0, s_bg, &[]);
                        draw_gpu_primitives(&mut pass, gpu_model, &self.fallback_tex_bind_group);
                    }
                    for (pi, s_bg) in &shadow_prop_bgs {
                        let prop_gpu = &self.prop_gpus[*pi];
                        pass.set_bind_group(0, s_bg, &[]);
                        draw_gpu_primitives(&mut pass, prop_gpu, &self.fallback_tex_bind_group);
                    }
                }

                // Draw all opaque geometry first so transparent ghosts depth-test against both body and props.
                if let Some(gpu_model) = &self.gpu_model {
                    pass.set_pipeline(&self.mesh_pipeline);
                    pass.set_bind_group(0, &gpu_model.mesh_bind_group, &[]);
                    draw_gpu_primitives(&mut pass, gpu_model, &self.fallback_tex_bind_group);
                }

                // Hide props while painting character weights.
                let shown = self.prop_gpus.iter().zip(&opts.prop_skins);
                for (prop_gpu, _) in shown.filter(|(_, m)| m.is_some() && opts.weight_bone.is_none()) {
                    pass.set_pipeline(&self.mesh_pipeline);
                    pass.set_bind_group(0, &prop_gpu.mesh_bind_group, &[]);
                    draw_gpu_primitives(&mut pass, prop_gpu, &self.fallback_tex_bind_group);
                }

                if let Some((wvb, wcount)) = &wire_vb {
                    pass.set_pipeline(&self.line_depth_pipeline);
                    pass.set_bind_group(0, &self.line_bind_group, &[]);
                    pass.set_vertex_buffer(0, wvb.slice(..));
                    pass.draw(0..*wcount, 0..1);
                }

                if !ghost_mesh_bgs.is_empty() || !ghost_prop_bgs.is_empty() {
                    pass.set_pipeline(&self.ghost_mesh_pipeline);
                    if let Some(gpu_model) = &self.gpu_model {
                        for g_bg in &ghost_mesh_bgs {
                            pass.set_bind_group(0, g_bg, &[]);
                            draw_gpu_primitives(&mut pass, gpu_model, &self.fallback_tex_bind_group);
                        }
                    }
                    for (prop_idx, g_bg) in &ghost_prop_bgs {
                        let prop_gpu = &self.prop_gpus[*prop_idx];
                        pass.set_bind_group(0, g_bg, &[]);
                        draw_gpu_primitives(&mut pass, prop_gpu, &self.fallback_tex_bind_group);
                    }
                }
            }

            if let Some((vb, count)) = &bone_vb {
                pass.set_pipeline(&self.line_xray_pipeline);
                pass.set_bind_group(0, &self.line_bind_group, &[]);
                pass.set_vertex_buffer(0, vb.slice(..));
                pass.draw(0..*count, 0..1);
            }
        }

        queue.submit(Some(encoder.finish()));
    }

    pub fn readback_rgba(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Vec<u8> {
        let bytes_per_pixel = 4_u32;
        let unpadded_bytes_per_row = self.width * bytes_per_pixel;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bytes_per_row = unpadded_bytes_per_row.div_ceil(align) * align;
        let buffer_size = (padded_bytes_per_row * self.height) as u64;

        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback_staging_buffer"),
            size: buffer_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("readback_encoder"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.color_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bytes_per_row),
                    rows_per_image: Some(self.height),
                },
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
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
        rx.recv().expect("map channel").expect("map_async failed");

        let mapped = slice.get_mapped_range().expect("get_mapped_range failed");
        let mut rgba = Vec::with_capacity((unpadded_bytes_per_row * self.height) as usize);
        for row in 0..self.height as usize {
            let start = row * padded_bytes_per_row as usize;
            let end = start + unpadded_bytes_per_row as usize;
            rgba.extend_from_slice(&mapped[start..end]);
        }
        drop(mapped);
        staging.unmap();
        rgba
    }
}

fn create_offscreen_targets(
    device: &wgpu::Device,
    width: u32,
    height: u32,
) -> (
    wgpu::Texture,
    wgpu::TextureView,
    wgpu::Texture,
    wgpu::TextureView,
    wgpu::Texture,
    wgpu::TextureView,
) {
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let msaa_color_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("viewport_msaa_color_tex"),
        size,
        mip_level_count: 1,
        sample_count: MSAA_SAMPLES,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let msaa_color_view = msaa_color_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let color_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("viewport_color_tex"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("viewport_depth_tex"),
        size,
        mip_level_count: 1,
        sample_count: MSAA_SAMPLES,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());
    (
        msaa_color_tex,
        msaa_color_view,
        color_tex,
        color_view,
        depth_tex,
        depth_view,
    )
}

#[allow(clippy::too_many_arguments)]
fn create_material_bind_group(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    width: u32,
    height: u32,
    rgba: &[u8],
    base_color: [f32; 4],
    has_texture: bool,
    metallic: f32,
    roughness: f32,
    emissive: [f32; 3],
    alpha_cutoff: f32,
) -> wgpu::BindGroup {
    const WHITE: [u8; 4] = [255; 4];
    // Textures above the GPU limit (16K maps) are scaled down, and a pixel buffer that does not
    // match its size falls back to plain colour; either would make wgpu panic.
    let max_dim = device.limits().max_texture_dimension_2d;
    let valid = width > 0 && height > 0 && rgba.len() == 4 * width as usize * height as usize;
    let scaled;
    let (width, height, rgba, has_texture) = if !valid {
        (1, 1, &WHITE[..], false)
    } else if width > max_dim || height > max_dim {
        let s = max_dim as f32 / width.max(height) as f32;
        let (nw, nh) = (
            ((width as f32 * s) as u32).clamp(1, max_dim),
            ((height as f32 * s) as u32).clamp(1, max_dim),
        );
        match image::RgbaImage::from_raw(width, height, rgba.to_vec()) {
            Some(img) => {
                scaled = image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle)
                    .into_raw();
                (nw, nh, &scaled[..], has_texture)
            }
            None => (1, 1, &WHITE[..], false),
        }
    } else {
        (width, height, rgba, has_texture)
    };
    let size = wgpu::Extent3d {
        width: width.max(1),
        height: height.max(1),
        depth_or_array_layers: 1,
    };
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("material_base_tex"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * size.width),
            rows_per_image: Some(size.height),
        },
        size,
    );
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    let mat_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("material_uniforms"),
        contents: bytemuck::bytes_of(&MaterialUniforms {
            base_color,
            flags: [
                if has_texture { 1.0 } else { 0.0 },
                metallic,
                roughness,
                alpha_cutoff,
            ],
            emissive: [emissive[0], emissive[1], emissive[2], 0.0],
        }),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("tex_bind_group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: mat_buf.as_entire_binding(),
            },
        ],
    })
}

fn build_grid_vertices(half_extent_meters: i32, step: f32) -> Vec<LineVertex> {
    let mut verts = Vec::new();
    let max_m = half_extent_meters as f32;
    let steps = (max_m / step).round() as i32;
    for i in -steps..=steps {
        let p = i as f32 * step;
        let is_major = i % 2 == 0;
        let col_minor = [0.23, 0.25, 0.30, 0.85];
        let col_major = [0.32, 0.35, 0.41, 0.95];
        let c = if is_major { col_major } else { col_minor };

        if i == 0 {
            // Z axis (blue) and X axis (red)
            verts.push(LineVertex {
                position: [-max_m, 0.0, 0.0],
                color: [0.65, 0.25, 0.25, 0.9],
            });
            verts.push(LineVertex {
                position: [max_m, 0.0, 0.0],
                color: [0.85, 0.28, 0.28, 0.95],
            });
            verts.push(LineVertex {
                position: [0.0, 0.0, -max_m],
                color: [0.25, 0.35, 0.70, 0.9],
            });
            verts.push(LineVertex {
                position: [0.0, 0.0, max_m],
                color: [0.28, 0.48, 0.90, 0.95],
            });
        } else {
            verts.push(LineVertex {
                position: [p, 0.0, -max_m],
                color: c,
            });
            verts.push(LineVertex {
                position: [p, 0.0, max_m],
                color: c,
            });
            verts.push(LineVertex {
                position: [-max_m, 0.0, p],
                color: c,
            });
            verts.push(LineVertex {
                position: [max_m, 0.0, p],
                color: c,
            });
        }
    }
    verts
}

fn build_bone_lines(
    model: &Model,
    world_mats: &[Mat4],
    selected_bone: Option<usize>,
    selected_bones: &[usize],
    all_bones_selected: bool,
    visible: Option<&[bool]>,
) -> Vec<LineVertex> {
    let normal_col = if all_bones_selected {
        [1.0, 0.72, 0.20, 0.98]
    } else {
        [0.22, 0.82, 0.95, 0.95]
    };
    build_bone_lines_colored(
        model,
        world_mats,
        selected_bone,
        selected_bones,
        normal_col,
        [1.0, 0.65, 0.12, 1.0],
        [1.0, 0.78, 0.25, 0.98],
        None,
        visible,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_bone_lines_colored(
    model: &Model,
    world_mats: &[Mat4],
    selected_bone: Option<usize>,
    selected_bones: &[usize],
    normal_col: [f32; 4],
    active_col: [f32; 4],
    secondary_col: [f32; 4],
    bone_filter: Option<&[usize]>,
    visible: Option<&[bool]>,
) -> Vec<LineVertex> {
    let mut verts = Vec::new();

    for (i, bone) in model.skeleton.bones.iter().enumerate() {
        if let Some(filter) = bone_filter {
            if !filter.contains(&i) {
                continue;
            }
        }
        if visible.is_some_and(|v| !v.get(i).copied().unwrap_or(true)) {
            continue;
        }
        let Some(pos) = world_mats.get(i).map(|m| m.transform_point3(Vec3::ZERO)) else {
            continue;
        };
        let is_active = selected_bone == Some(i);
        let is_secondary = !is_active && selected_bones.contains(&i);
        let col = if is_active {
            active_col
        } else if is_secondary {
            secondary_col
        } else {
            normal_col
        };

        // Across hidden bones the line reaches the nearest drawn one, so it does not end in the air.
        let parent = match visible {
            Some(v) => anim_core::visible_parent_bone(&model.skeleton, i, v),
            None => bone.parent,
        };
        if let Some(p) = parent {
            if let Some(p_pos) = world_mats.get(p).map(|m| m.transform_point3(Vec3::ZERO)) {
                verts.push(LineVertex {
                    position: p_pos.to_array(),
                    color: col,
                });
                verts.push(LineVertex {
                    position: pos.to_array(),
                    color: col,
                });
            }
        }

        // Small joint cross marker
        let r = if is_active {
            0.026
        } else if is_secondary {
            0.021
        } else {
            0.012
        };
        for axis in [Vec3::X * r, Vec3::Y * r, Vec3::Z * r] {
            verts.push(LineVertex {
                position: (pos - axis).to_array(),
                color: col,
            });
            verts.push(LineVertex {
                position: (pos + axis).to_array(),
                color: col,
            });
        }
    }
    verts
}

/// Lays equal-size RGBA frames out in a grid, row by row, `cols` wide.
pub fn contact_sheet(frames: &[Vec<u8>], w: u32, h: u32, cols: u32) -> Vec<u8> {
    let cols = cols.max(1);
    let rows = (frames.len() as u32).div_ceil(cols).max(1);
    let (sw, sh) = (w * cols, h * rows);
    let mut out = vec![0u8; (sw * sh * 4) as usize];
    for (i, f) in frames.iter().enumerate() {
        let (cx, cy) = (i as u32 % cols * w, i as u32 / cols * h);
        for y in 0..h {
            let src = (y * w * 4) as usize;
            let dst = (((cy + y) * sw + cx) * 4) as usize;
            out[dst..dst + (w * 4) as usize].copy_from_slice(&f[src..src + (w * 4) as usize]);
        }
    }
    out
}

/// Sheet size for `n` frames: about square, never wider than 4.
pub fn sheet_cols(n: usize) -> u32 {
    ((n as f32).sqrt().ceil() as u32).clamp(1, 4)
}

fn build_wireframe_lines(model: &Model, skin_mats: &[Mat4], weights: &BTreeMap<String,f32>) -> Vec<LineVertex> {
    let mut verts = Vec::new();
    let col = [0.08, 0.12, 0.18, 0.55];
    for prim in &model.primitives {
        let mut skinned: Vec<Vec3> = Vec::with_capacity(prim.vertices.len());
        let morphed = (!weights.is_empty() && !prim.morph_targets.is_empty()).then(|| prim.morphed_vertices(weights));
        for v in morphed.as_ref().unwrap_or(&prim.vertices) {
            let p = Vec3::from(v.position);
            let mut out = Vec3::ZERO;
            let mut wsum = 0.0_f32;
            for k in 0..4 {
                let w = v.weights[k];
                if w > 0.0 {
                    let m = skin_mats.get(v.joints[k] as usize).copied().unwrap_or(Mat4::IDENTITY);
                    out += m.transform_point3(p) * w;
                    wsum += w;
                }
            }
            skinned.push(if wsum > 1e-6 { out } else { p });
        }
        // Cap extreme dense meshes to keep interactive viewport smooth.
        let step = (prim.indices.len() / 3 / 40_000).max(1);
        for tri in prim.indices.chunks_exact(3).step_by(step) {
            let (Some(&a), Some(&b), Some(&c)) = (
                skinned.get(tri[0] as usize),
                skinned.get(tri[1] as usize),
                skinned.get(tri[2] as usize),
            ) else {
                continue;
            };
            for (p0, p1) in [(a, b), (b, c), (c, a)] {
                verts.push(LineVertex { position: p0.to_array(), color: col });
                verts.push(LineVertex { position: p1.to_array(), color: col });
            }
        }
    }
    verts
}

fn draw_gpu_primitives<'a>(
    pass: &mut wgpu::RenderPass<'a>,
    gpu: &'a GpuModel,
    fallback: &'a wgpu::BindGroup,
) {
    for prim in &gpu.primitives {
        let tex_bg = prim
            .material_index
            .and_then(|idx| gpu.materials.get(idx))
            .map(|m| &m.bind_group)
            .unwrap_or(fallback);
        pass.set_bind_group(1, tex_bg, &[]);
        pass.set_vertex_buffer(0, prim.vertex_buffer.slice(..));
        pass.set_index_buffer(prim.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..prim.index_count, 0, 0..1);
    }
}

#[cfg(test)]
pub(crate) static WGPU_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use anim_core::{create_builtin_weapon_prop, BuiltinPropKind, OrbitCamera};

    #[test]
    fn ghost_props_render_and_hide_in_weight_view() {
        let _gpu = WGPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        })) else {
            return;
        };
        let Ok((device, queue)) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("ghost_prop_test_device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: Default::default(),
            trace: Default::default(),
            experimental_features: Default::default(),
        })) else {
            return;
        };

        let prop = create_builtin_weapon_prop(BuiltinPropKind::Sword, 0);
        let mut renderer = ViewportRenderer::new(&device, &queue, 128, 128);
        renderer.upload_props(&device, &queue, &[prop]);

        let mut cam = OrbitCamera::default();
        cam.target = Vec3::new(0.2, 0.35, 0.0);
        cam.distance = 1.6;
        cam.yaw = 0.0;
        cam.pitch = 0.05;
        let vp = cam.view_proj(1.0);
        let eye = cam.eye();

        let base_opts = RenderOptions {
            show_mesh: true,
            show_bones: false,
            show_grid: false,
            prop_skins: vec![Some(vec![Mat4::IDENTITY])],
            ..Default::default()
        };
        renderer.render(&device, &queue, vp, eye, None, &[], &[], &base_opts);
        let base_rgba = renderer.readback_rgba(&device, &queue);

        let mut ghost_opts = RenderOptions {
            show_mesh: true,
            show_bones: false,
            show_grid: false,
            prop_skins: vec![Some(vec![Mat4::IDENTITY])],
            ghost_props: vec![(
                vec![Some(vec![Mat4::from_translation(Vec3::new(0.35, 0.0, 0.0))])],
                [0.15, 0.55, 1.0, 0.55],
            )],
            ..Default::default()
        };
        renderer.render(&device, &queue, vp, eye, None, &[], &[], &ghost_opts);
        let ghost_rgba = renderer.readback_rgba(&device, &queue);

        let blue_shifted_pixels = base_rgba
            .chunks_exact(4)
            .zip(ghost_rgba.chunks_exact(4))
            .filter(|(a, b)| b[2] > a[2].saturating_add(15))
            .count();
        assert!(
            blue_shifted_pixels > 20,
            "expected tinted ghost prop pixels, found {blue_shifted_pixels}"
        );

        // Weight painting hides props and their ghosts alike.
        ghost_opts.weight_bone = Some(0);
        renderer.render(&device, &queue, vp, eye, None, &[], &[], &ghost_opts);
        let weight_rgba = renderer.readback_rgba(&device, &queue);
        let non_bg = weight_rgba
            .chunks_exact(4)
            .filter(|px| px[0] != 30 || px[1] != 33 || px[2] != 40)
            .count();
        assert_eq!(non_bg, 0, "props and prop ghosts must be hidden in weight view");

        // Moving the child alone must affect both passes. All vertices follow that child,
        // so the result must match the rigid control rendered at the same world location.
        let mut rig = create_builtin_weapon_prop(BuiltinPropKind::Sword, 0);
        let mut child = rig.model.skeleton.bones[0].clone();
        child.name = "hinge".into();
        child.parent = Some(0);
        rig.model.skeleton.bones.push(child);
        rig.bone_poses = rig.model.skeleton.rest_pose();
        for v in rig.model.primitives.iter_mut().flat_map(|p| &mut p.vertices) {
            v.joints[0] = 1;
        }
        let shifted = anim_core::Transform { translation: Vec3::X * 0.35, ..Default::default() };
        rig.set_local(Some(1), anim_core::Transform::IDENTITY, Some((0, 0.)));
        rig.set_local(Some(1), shifted, Some((0, 1.)));
        let props = [rig];
        renderer.upload_props(&device, &queue, &props);
        let mut rig_opts = RenderOptions {
            show_grid: false, show_bones: false, use_dqs: true,
            prop_skins: prop_skins(&[], &props, Some(0), 0.),
            ghost_props: vec![(prop_skins(&[], &props, Some(0), 1.), [0.15, 0.55, 1.0, 0.55])],
            ..Default::default()
        };
        renderer.render(&device, &queue, vp, eye, None, &[], &[], &rig_opts);
        let rendered = renderer.readback_rgba(&device, &queue);
        assert!(rendered == ghost_rgba, "child skin palette was not used by the ghost");
        rig_opts.ghost_props.clear();
        rig_opts.prop_skins = prop_skins(&[], &props, Some(0), 1.);
        renderer.render(&device, &queue, vp, eye, None, &[], &[], &rig_opts);
        let shifted_rgba = renderer.readback_rgba(&device, &queue);
        assert!(shifted_rgba != base_rgba, "moving a weighted child must change the rendered prop");
    }

    #[test]
    fn a_silhouette_is_black_on_a_light_background() {
        let _gpu = WGPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) else { return };
        let Ok((device, queue)) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())) else { return };
        let mut renderer = ViewportRenderer::new(&device, &queue, 128, 128);
        renderer.upload_props(&device, &queue, &[create_builtin_weapon_prop(BuiltinPropKind::Shield, 0)]);
        let mut cam = OrbitCamera::default();
        cam.target = Vec3::new(0.0, 0.3, 0.0);
        cam.distance = 1.6;
        let opts = RenderOptions {
            silhouette: true,
            show_bones: false,
            show_grid: false,
            prop_skins: vec![Some(vec![Mat4::from_translation(Vec3::Y * 0.4)])],
            ..Default::default()
        };
        renderer.render(&device, &queue, cam.view_proj(1.0), cam.eye(), None, &[], &[], &opts);
        let rgba = renderer.readback_rgba(&device, &queue);
        let count = |low: u8, high: u8| rgba.chunks_exact(4).filter(|p| p[..3].iter().all(|c| (low..=high).contains(c))).count();
        let (black, light, all) = (count(10, 20), count(230, 242), 128 * 128);
        assert!(black > 200 && light > all / 2, "black {black}, light {light}");
        assert!(black + light > all * 95 / 100, "only the edges are in between: black {black}, light {light}");
    }

    #[test]
    fn floor_shadow_matcap_and_dqs_render() {
        let _gpu = WGPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let Some(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: None,
                force_fallback_adapter: false,
                ..Default::default()
            }))
            .ok()
        else {
            return;
        };
        let Ok((device, queue)) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("shadow_test_device"),
            ..Default::default()
        })) else {
            return;
        };

        let prop = create_builtin_weapon_prop(BuiltinPropKind::Shield, 0);
        let mut renderer = ViewportRenderer::new(&device, &queue, 128, 128);
        renderer.upload_props(&device, &queue, &[prop]);

        let mut cam = OrbitCamera::default();
        cam.target = Vec3::new(0.0, 0.3, 0.0);
        cam.distance = 2.6;
        cam.pitch = 0.55;
        let vp = cam.view_proj(1.0);
        let eye = cam.eye();

        let elevated = Mat4::from_translation(Vec3::new(0.0, 0.7, 0.0));
        let no_shadow = RenderOptions {
            show_grid: false,
            show_bones: false,
            show_floor_shadow: false,
            prop_skins: vec![Some(vec![elevated])],
            ..Default::default()
        };
        renderer.render(&device, &queue, vp, eye, None, &[], &[], &no_shadow);
        let plain_rgba = renderer.readback_rgba(&device, &queue);

        let with_shadow = RenderOptions {
            show_floor_shadow: true,
            shading_mode: ShadingMode::MatCap,
            use_dqs: true,
            ..no_shadow
        };
        renderer.render(&device, &queue, vp, eye, None, &[], &[], &with_shadow);
        let shadow_rgba = renderer.readback_rgba(&device, &queue);

        // Floor shadow darkens background pixels below the floating shield.
        let darkened_bg = plain_rgba
            .chunks_exact(4)
            .zip(shadow_rgba.chunks_exact(4))
            .filter(|(a, b)| a[0] == 30 && a[1] == 33 && a[2] == 40 && b[2] + 4 < a[2])
            .count();
        assert!(
            darkened_bg > 15,
            "expected planar floor shadow pixels darkening background, found {darkened_bg}"
        );
    }

    #[test]
    fn hidden_bones_lose_their_cross_and_the_line_reaches_the_nearest_shown_bone() {
        let bone = |name: &str, parent| anim_core::Bone {
            name: name.into(),
            parent,
            rest_local: anim_core::Transform::IDENTITY,
            inverse_bind: Mat4::IDENTITY,
        };
        let model = Model {
            name: "chain".into(),
            skeleton: anim_core::Skeleton { fbx_frames: false, bones: vec![bone("root", None), bone("twist", Some(0)), bone("hand", Some(1))] },
            primitives: Vec::new(),
            materials: Vec::new(),
            clips: Vec::new(),
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ONE,
        };
        let world: Vec<Mat4> = (0..3).map(|i| Mat4::from_translation(Vec3::Y * i as f32)).collect();
        // Every bone: 3 crosses of 6 points and 2 lines of 2.
        assert_eq!(build_bone_lines(&model, &world, None, &[], false, None).len(), 22);
        let lines = build_bone_lines(&model, &world, None, &[], false, Some(&[true, false, true]));
        // root's cross, then hand: one line from root to hand and its cross. Nothing at the twist bone.
        assert_eq!(lines.len(), 14);
        assert_eq!((lines[6].position, lines[7].position), ([0.0, 0.0, 0.0], [0.0, 2.0, 0.0]));
        assert!(lines.iter().all(|v| (v.position[1] - 1.0).abs() > 0.1), "nothing drawn at the hidden bone");
    }
}

#[test]
fn gui_43_wireframe_uses_morph() {
    let mut model = Model {
        name: "face".into(),
        skeleton: anim_core::Skeleton { fbx_frames: false, bones: vec![] },
        materials: vec![],
        clips: vec![],
        primitives: vec![],
        bounds_min: Vec3::ZERO,
        bounds_max: Vec3::ONE,
    };
    model.primitives.push(anim_core::mesh::MeshPrimitive {
        name: "lip".into(),
        indices: vec![0, 1, 2],
        material_index: None,
        vertices: vec![bytemuck::Zeroable::zeroed(); 3],
        morph_targets: vec![anim_core::mesh::MorphTarget {
            name: "smile".into(),
            position_deltas: vec![[0., 1., 0.]; 3],
            normal_deltas: vec![],
        }],
    });
    let lines = build_wireframe_lines(&model, &[], &BTreeMap::from([("smile".into(), 0.5)]));
    assert_eq!(lines[0].position, [0., 0.5, 0.]);
}

/// World-space joint palettes in upload order, including slots for hidden props.
pub type PropSkins = Vec<Option<Vec<Mat4>>>;

pub fn prop_skins(sockets: &[Mat4], props: &[AttachedProp], clip: Option<usize>, time: f64) -> PropSkins {
    props.iter().map(|p| p.visible.then(|| p.world_skin(sockets, clip, time))).collect()
}
