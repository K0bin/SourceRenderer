use bytemuck::{Pod, Zeroable};
use smallvec::SmallVec;
use sourcerenderer_core::{Matrix4, Vec2, Vec2I, Vec2UI, Vec3UI};
use std::cell::Ref;
use std::sync::Arc;

use super::draw_prep::DrawPrepPass;
use super::gpu_scene::DRAW_CAPACITY;
use super::rt_shadows::RTShadowPass;
use crate::graphics::*;
use crate::renderer::PointLight;
use crate::renderer::asset::{GraphicsPipelineHandle, GraphicsPipelineInfo, *};
use crate::renderer::drawable::View;
use crate::renderer::light::DirectionalLight;
use crate::renderer::passes::light_binning;
use crate::renderer::passes::ssao::SsaoPass;
use crate::renderer::passes::taa::scaled_halton_point;
use crate::renderer::renderer_resources::{HistoryResourceEntry, RendererResources, TextureAccessor};
use crate::renderer::renderer_scene::RendererScene;

#[allow(unused)]
#[repr(C)]
#[derive(Debug, Clone, Copy, Zeroable, Pod)]
struct FrameData {
    swapchain_transform: Matrix4,
    jitter: Vec2,
    z_near: f32,
    z_far: f32,
    rt_size: Vec2UI,
    cluster_z_bias: f32,
    cluster_z_scale: f32,
    cluster_count: Vec3UI,
    point_light_count: u32,
    directional_light_count: u32,
    _padding0: u32,
    _padding1: u32,
    _padding2: u32,
}

#[allow(unused)]
pub struct GeometryPass {
    sampler: Arc<Sampler>,
    pipeline: GraphicsPipelineHandle,
}

impl GeometryPass {
    pub const GEOMETRY_PASS_TEXTURE_NAME: &'static str = "geometry";
    pub const MOTION_TEXTURE_NAME: &'static str = "Motion";
    pub const NORMALS_TEXTURE_NAME: &'static str = "Normals";
    pub const SPECULAR_TEXTURE_NAME: &'static str = "Specular";

    #[allow(unused)]
    pub fn new(
        device: &Arc<Device>,
        swapchain: &Swapchain,
        resources: &mut RendererResources,
        assets: &RendererAssets,
    ) -> Self {
        let texture_info = TextureInfo {
            dimension: TextureDimension::Dim2D,
            format: Format::RGBA8UNorm,
            width: swapchain.width(),
            height: swapchain.height(),
            depth: 1,
            mip_levels: 1,
            array_length: 1,
            samples: SampleCount::Samples1,
            usage: TextureUsage::SAMPLED
                | TextureUsage::RENDER_TARGET
                | TextureUsage::COPY_SRC
                | TextureUsage::STORAGE,
            supports_srgb: false,
        };
        resources.create_texture(Self::GEOMETRY_PASS_TEXTURE_NAME, &texture_info, false);

        resources.create_texture(
            Self::MOTION_TEXTURE_NAME,
            &TextureInfo {
                dimension: TextureDimension::Dim2D,
                format: Format::RG32Float,
                width: swapchain.width(),
                height: swapchain.height(),
                depth: 1,
                mip_levels: 1,
                array_length: 1,
                samples: SampleCount::Samples1,
                usage: TextureUsage::RENDER_TARGET | TextureUsage::SAMPLED,
                supports_srgb: false,
            },
            true,
        );

        resources.create_texture(
            Self::NORMALS_TEXTURE_NAME,
            &TextureInfo {
                dimension: TextureDimension::Dim2D,
                format: Format::RGBA32Float,
                width: swapchain.width(),
                height: swapchain.height(),
                depth: 1,
                mip_levels: 1,
                array_length: 1,
                samples: SampleCount::Samples1,
                usage: TextureUsage::RENDER_TARGET | TextureUsage::SAMPLED,
                supports_srgb: false,
            },
            false,
        );

        let sampler = Arc::new(device.create_sampler(
            &SamplerInfo {
                mag_filter: Filter::Linear,
                min_filter: Filter::Linear,
                mip_filter: Filter::Linear,
                address_mode_u: AddressMode::Repeat,
                address_mode_v: AddressMode::Repeat,
                address_mode_w: AddressMode::Repeat,
                mip_bias: 0.0,
                max_anisotropy: 1f32,
                compare_op: None,
                min_lod: 0.0,
                max_lod: None,
            },
            None,
        ));

        let vs_path = crate::renderer::shader_path!("geometry_bindless.vert");
        let fs_path = crate::renderer::shader_path!("geometry_bindless.frag");
        let pipeline_info: GraphicsPipelineInfo = GraphicsPipelineInfo {
            vs: PathPipelineShaderStage::empty_spec_consts(&vs_path),
            fs: Some(PathPipelineShaderStage::empty_spec_consts(&fs_path)),
            primitive_type: PrimitiveType::Triangles,
            vertex_layout: VertexLayoutInfo {
                input_assembler: &[InputAssemblerElement {
                    binding: 0,
                    stride: 64,
                    input_rate: InputRate::PerVertex,
                }],
                shader_inputs: &[
                    ShaderInputElement {
                        input_assembler_binding: 0,
                        location_vk_mtl: 0,
                        semantic_name_d3d: String::from(""),
                        semantic_index_d3d: 0,
                        offset: 0,
                        format: Format::RGB32Float,
                    },
                    ShaderInputElement {
                        input_assembler_binding: 0,
                        location_vk_mtl: 1,
                        semantic_name_d3d: String::from(""),
                        semantic_index_d3d: 0,
                        offset: 16,
                        format: Format::RGB32Float,
                    },
                    ShaderInputElement {
                        input_assembler_binding: 0,
                        location_vk_mtl: 2,
                        semantic_name_d3d: String::from(""),
                        semantic_index_d3d: 0,
                        offset: 32,
                        format: Format::RG32Float,
                    },
                    ShaderInputElement {
                        input_assembler_binding: 0,
                        location_vk_mtl: 3,
                        semantic_name_d3d: String::from(""),
                        semantic_index_d3d: 0,
                        offset: 40,
                        format: Format::RG32Float,
                    },
                    ShaderInputElement {
                        input_assembler_binding: 0,
                        location_vk_mtl: 4,
                        semantic_name_d3d: String::from(""),
                        semantic_index_d3d: 0,
                        offset: 48,
                        format: Format::R32Float,
                    },
                ],
            },
            rasterizer: RasterizerInfo {
                fill_mode: FillMode::Fill,
                cull_mode: CullMode::Back,
                front_face: FrontFace::Clockwise,
                sample_count: SampleCount::Samples1,
            },
            depth_stencil: DepthStencilInfo {
                depth_test_enabled: true,
                depth_write_enabled: true,
                depth_func: CompareFunc::LessEqual,
                stencil_enable: false,
                stencil_read_mask: 0u8,
                stencil_write_mask: 0u8,
                stencil_front: StencilInfo::default(),
                stencil_back: StencilInfo::default(),
            },
            blend: BlendInfo {
                alpha_to_coverage_enabled: false,
                logic_op_enabled: false,
                logic_op: LogicOp::And,
                constants: [0f32, 0f32, 0f32, 0f32],
                attachments: &[AttachmentBlendInfo::default()],
            },
            render_target_formats: &[texture_info.format, Format::RG32Float, Format::RGBA32Float],
            depth_stencil_format: Format::D24S8,
        };

        let pipeline = assets.request_graphics_pipeline(&pipeline_info);

        Self { sampler, pipeline }
    }

    #[inline(always)]
    pub(super) fn is_ready(&self, assets: &RendererAssetsReadOnly<'_>) -> bool {
        assets.get_graphics_pipeline(self.pipeline).is_some()
    }

    #[profiling::function]
    pub(super) fn execute(
        &mut self,
        cmd_buffer: &mut CommandBuffer,
        barriers: &RendererResources,
        device: &Arc<crate::graphics::Device>,
        depth_name: &str,
        scene: &RendererScene,
        view: &View,
        gpu_scene: &TransientBufferSlice,
        zero_texture_view: &Arc<TextureView>,
        _zero_texture_view_black: &Arc<TextureView>,
        lightmap: &Arc<RendererTexture>,
        swapchain_transform: Matrix4,
        frame: u64,
        camera_buffer: &Arc<BufferSlice>,
        vertex_buffer: &Arc<BufferSlice>,
        index_buffer: &Arc<BufferSlice>,
        assets: &RendererAssetsReadOnly<'_>,
    ) {
        cmd_buffer.begin_label("Geometry pass");
        let mut batch = cmd_buffer.barrier_batch();
        let draw_buffer = barriers.access_buffer(
            &mut batch,
            DrawPrepPass::INDIRECT_DRAW_BUFFER,
            BarrierSync::INDIRECT,
            BarrierAccess::INDIRECT_READ,
            HistoryResourceEntry::Current,
        );

        let rtv = barriers.access_view(
            &mut batch,
            Self::GEOMETRY_PASS_TEXTURE_NAME,
            BarrierSync::RENDER_TARGET,
            BarrierAccess::RENDER_TARGET_READ | BarrierAccess::RENDER_TARGET_WRITE,
            TextureLayout::RenderTarget,
            true,
            &TextureViewInfo::default(),
            HistoryResourceEntry::Current,
        );

        let motion = barriers.access_view(
            &mut batch,
            Self::MOTION_TEXTURE_NAME,
            BarrierSync::RENDER_TARGET,
            BarrierAccess::RENDER_TARGET_WRITE,
            TextureLayout::RenderTarget,
            true,
            &TextureViewInfo::default(),
            HistoryResourceEntry::Current,
        );

        let normals = barriers.access_view(
            &mut batch,
            Self::NORMALS_TEXTURE_NAME,
            BarrierSync::RENDER_TARGET,
            BarrierAccess::RENDER_TARGET_WRITE,
            TextureLayout::RenderTarget,
            true,
            &TextureViewInfo::default(),
            HistoryResourceEntry::Current,
        );

        let prepass_depth = barriers.access_view(
            &mut batch,
            depth_name,
            BarrierSync::EARLY_DEPTH | BarrierSync::LATE_DEPTH,
            BarrierAccess::DEPTH_STENCIL_READ,
            TextureLayout::DepthStencilRead,
            false,
            &TextureViewInfo::default(),
            HistoryResourceEntry::Current,
        );

        let ssao = barriers.access_view(
            &mut batch,
            SsaoPass::SSAO_TEXTURE_NAME,
            BarrierSync::FRAGMENT_SHADER | BarrierSync::COMPUTE_SHADER,
            BarrierAccess::SAMPLING_READ,
            TextureLayout::Sampled,
            false,
            &TextureViewInfo::default(),
            HistoryResourceEntry::Current,
        );

        let light_bitmask_buffer = barriers.access_buffer(
            &mut batch,
            light_binning::LightBinningPass::LIGHT_BINNING_BUFFER_NAME,
            BarrierSync::FRAGMENT_SHADER,
            BarrierAccess::STORAGE_READ,
            HistoryResourceEntry::Current,
        );

        let rt_shadows: TextureAccessor;
        let shadows = if device.supports_ray_tracing_pipeline() {
            rt_shadows = barriers.access_view(
                &mut batch,
                RTShadowPass::SHADOWS_TEXTURE_NAME,
                BarrierSync::FRAGMENT_SHADER,
                BarrierAccess::SAMPLING_READ,
                TextureLayout::Sampled,
                false,
                &TextureViewInfo::default(),
                HistoryResourceEntry::Current,
            );
            rt_shadows.view()
        } else {
            zero_texture_view
        };
        std::mem::drop(batch);

        cmd_buffer.begin_render_pass(&RenderPassBeginInfo {
            render_targets: &[
                RenderTarget {
                    view: rtv.view(),
                    load_op: LoadOpColor::Clear(ClearColor::BLACK),
                    store_op: StoreOp::Store,
                    texture_layout: TextureLayout::RenderTarget,
                },
                RenderTarget {
                    view: motion.view(),
                    load_op: LoadOpColor::Clear(ClearColor::BLACK),
                    store_op: StoreOp::Store,
                    texture_layout: TextureLayout::RenderTarget,
                },
                RenderTarget {
                    view: normals.view(),
                    load_op: LoadOpColor::Clear(ClearColor::BLACK),
                    store_op: StoreOp::Store,
                    texture_layout: TextureLayout::RenderTarget,
                },
            ],
            depth_stencil: Some(&DepthStencilAttachment {
                view: prepass_depth.view(),
                load_op: LoadOpDepthStencil::Load,
                store_op: StoreOp::Store,
                texture_layout: TextureLayout::DepthStencilReadWrite,
            }),
            query_range: None,
            resume_suspend: RenderPassResumeSuspend::empty(),
        });

        let rtv_info = rtv.texture().info();
        let cluster_count = Vec3UI::new(16, 9, 24);
        let near = view.near_plane;
        let far = view.far_plane;
        let cluster_z_scale = (cluster_count.z as f32) / (far / near).log2();
        let cluster_z_bias = -(cluster_count.z as f32) * (near).log2() / (far / near).log2();
        let per_frame = FrameData {
            swapchain_transform,
            jitter: scaled_halton_point(rtv_info.width, rtv_info.height, (frame % 8) as u32 + 1),
            z_near: near,
            z_far: far,
            rt_size: Vec2UI::new(rtv_info.width, rtv_info.height),
            cluster_z_bias,
            cluster_z_scale,
            cluster_count,
            point_light_count: scene.point_lights().len() as u32,
            directional_light_count: scene.directional_lights().len() as u32,
            ..Zeroable::zeroed()
        };
        let mut point_lights = SmallVec::<[PointLight; 16]>::new();
        for point_light in scene.point_lights() {
            point_lights.push(PointLight {
                position: point_light.position,
                intensity: point_light.intensity,
            });
        }
        let mut directional_lights = SmallVec::<[DirectionalLight; 16]>::new();
        for directional_light in scene.directional_lights() {
            directional_lights.push(DirectionalLight {
                direction: directional_light.direction,
                intensity: directional_light.intensity,
            });
        }
        let per_frame_buffer = cmd_buffer
            .upload_dynamic_data(device, &[per_frame], BufferUsage::CONSTANT)
            .unwrap();
        let point_light_buffer = cmd_buffer
            .upload_dynamic_data(device, &point_lights[..], BufferUsage::STORAGE)
            .unwrap();
        let directional_light_buffer = cmd_buffer
            .upload_dynamic_data(device, &directional_lights[..], BufferUsage::STORAGE)
            .unwrap();

        let pipeline = assets.get_graphics_pipeline(self.pipeline).unwrap();
        cmd_buffer.set_pipeline(PipelineBinding::Graphics(&pipeline));
        cmd_buffer.set_viewports(&[Viewport {
            position: Vec2::new(0.0f32, 0.0f32),
            extent: Vec2::new(rtv_info.width as f32, rtv_info.height as f32),
            min_depth: 0.0f32,
            max_depth: 1.0f32,
        }]);
        cmd_buffer.set_scissors(&[Scissor {
            position: Vec2I::new(0, 0),
            extent: Vec2UI::new(rtv_info.width, rtv_info.height),
        }]);

        cmd_buffer.bind_sampling_view(
            BindingFrequency::Frequent,
            0,
            &lightmap.view,
            TextureLayout::Sampled,
        );
        cmd_buffer.bind_sampler(BindingFrequency::Frequent, 1, &self.sampler);
        cmd_buffer.bind_sampling_view(
            BindingFrequency::Frequent,
            2,
            &shadows,
            TextureLayout::Sampled,
        );
        cmd_buffer.bind_storage_buffer(
            BindingFrequency::Frequent,
            3,
            light_bitmask_buffer.buffer_ref(),
            0,
            WHOLE_BUFFER,
        );
        cmd_buffer.bind_sampling_view(
            BindingFrequency::Frequent,
            4,
            ssao.view(),
            TextureLayout::Sampled,
        );
        //cmd_buffer.bind_storage_buffer(BindingFrequency::Frequent, 5, clusters);

        cmd_buffer.set_vertex_buffer(0, BufferRef::Regular(vertex_buffer), 0);
        cmd_buffer.set_index_buffer(BufferRef::Regular(index_buffer), 0, IndexFormat::U32);

        cmd_buffer.finish_binding();
        cmd_buffer.draw_indexed_indirect_count(
            draw_buffer.buffer_ref(),
            4,
            draw_buffer.buffer_ref(),
            0,
            DRAW_CAPACITY,
            20,
        );

        cmd_buffer.end_render_pass();
        cmd_buffer.end_label();
    }
}
