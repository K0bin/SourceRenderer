use std::sync::Arc;
use bevy_math::{U8Vec4, Vec3A};
use bytemuck::{Pod, Zeroable};
use sourcerenderer_core::{Matrix4, Vec2, Vec2I, Vec2UI, Vec3, Vec4};

use crate::graphics::*;
use crate::renderer::asset::{GraphicsPipelineHandle, GraphicsPipelineInfo, PathPipelineShaderStage, RendererAssets, RendererAssetsReadOnly, RendererMaterial};
use crate::renderer::drawable::View;
use crate::renderer::MeshAttributeFlags;
use crate::renderer::renderer_resources::{HistoryResourceEntry, RendererResources};
use crate::renderer::renderer_scene::RendererScene;

pub struct GeometryPass {
    pipeline: GraphicsPipelineHandle,
    sampler: Arc<crate::graphics::Sampler>,
}

#[repr(C)]
#[derive(Clone, Copy, Zeroable, Pod)]
struct PushConsts {
    material_f0: Vec3,
    material_albedo_color: U8Vec4,
    roughness_factor: f32,
    metalness_factor: f32,
    _padding0: u32,
}

impl GeometryPass {
    pub const DEPTH_TEXTURE_NAME: &'static str = "Depth";

    pub(crate) fn new(
        device: &Arc<crate::graphics::Device>,
        assets: &RendererAssets,
        swapchain: &crate::graphics::Swapchain,
        _init_cmd_buffer: &mut crate::graphics::CommandBuffer,
        resources: &mut RendererResources,
    ) -> Self {
        let sampler = device.create_sampler(
            &SamplerInfo {
                mag_filter: Filter::Linear,
                min_filter: Filter::Linear,
                mip_filter: Filter::Linear,
                address_mode_u: AddressMode::Repeat,
                address_mode_v: AddressMode::Repeat,
                address_mode_w: AddressMode::ClampToEdge,
                mip_bias: 0.0f32,
                max_anisotropy: 1f32,
                compare_op: None,
                min_lod: 0.0f32,
                max_lod: None,
            },
            None,
        );

        resources.create_texture(
            Self::DEPTH_TEXTURE_NAME,
            &TextureInfo {
                dimension: TextureDimension::Dim2D,
                format: Format::D32,
                width: swapchain.width(),
                height: swapchain.height(),
                depth: 1,
                mip_levels: 1,
                array_length: 1,
                samples: SampleCount::Samples1,
                usage: TextureUsage::DEPTH_STENCIL,
                supports_srgb: false,
            },
            false,
        );

        let pipeline_mesh_attributes = MeshAttributeFlags::NORMAL | MeshAttributeFlags::UV;
        let vs_path = crate::renderer::shader_path!("web_geometry.web.vert");
        let fs_path = crate::renderer::shader_path!("web_geometry.web.frag");
        let pipeline_info: GraphicsPipelineInfo = GraphicsPipelineInfo {
            vs: PathPipelineShaderStage::empty_spec_consts(&vs_path),
            fs: Some(PathPipelineShaderStage::empty_spec_consts(&fs_path)),
            primitive_type: PrimitiveType::Triangles,
            vertex_layout: VertexLayoutInfo {
                input_assembler: &[InputAssemblerElement {
                    binding: 0,
                    stride: std::mem::size_of::<Vec3A>(),
                    input_rate: InputRate::PerVertex,
                }, InputAssemblerElement {
                    binding: 1,
                    stride: pipeline_mesh_attributes.stride(),
                    input_rate: InputRate::PerVertex,
                }],
                shader_inputs: &[
                    ShaderInputElement {
                        input_assembler_binding: 0, // Position
                        location_vk_mtl: 0,
                        semantic_name_d3d: String::from(""),
                        semantic_index_d3d: 0,
                        offset: 0,
                        format: Format::RGB32Float,
                    },
                    ShaderInputElement {
                        input_assembler_binding: 1, // Normal
                        location_vk_mtl: 1,
                        semantic_name_d3d: String::from(""),
                        semantic_index_d3d: 0,
                        offset: pipeline_mesh_attributes.offset(MeshAttributeFlags::NORMAL),
                        format: Format::RGB32Float,
                    },
                    ShaderInputElement {
                        input_assembler_binding: 1, // UV
                        location_vk_mtl: 2,
                        semantic_name_d3d: String::from(""),
                        semantic_index_d3d: 0,
                        offset: pipeline_mesh_attributes.offset(MeshAttributeFlags::UV),
                        format: Format::RG16Float,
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
                depth_func: CompareFunc::Less,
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
            render_target_formats: &[swapchain.format()],
            depth_stencil_format: Format::D32,
        };
        let pipeline = assets.request_graphics_pipeline(&pipeline_info);

        Self {
            pipeline,
            sampler: Arc::new(sampler),
        }
    }

    #[inline(always)]
    pub(crate) fn is_ready(&self, assets: &RendererAssetsReadOnly<'_>) -> bool {
        assets.get_graphics_pipeline(self.pipeline).is_some()
    }

    pub(crate) fn execute(
        &mut self,
        device: &Device,
        cmd_buffer: &mut CommandBuffer,
        scene: &RendererScene,
        view: &View,
        resources: &RendererResources,
        backbuffer: &Arc<TextureView>,
        backbuffer_handle: &BackendTexture,
        width: u32,
        height: u32,
        assets: &RendererAssetsReadOnly<'_>,
    ) {
        let mut barrier_batch = cmd_buffer.barrier_batch();

        barrier_batch.barrier(Barrier::RawTextureBarrier {
            old_sync: BarrierSync::empty(),
            new_sync: BarrierSync::RENDER_TARGET,
            old_access: BarrierAccess::empty(),
            new_access: BarrierAccess::RENDER_TARGET_WRITE | BarrierAccess::RENDER_TARGET_READ,
            old_layout: TextureLayout::Undefined,
            new_layout: TextureLayout::RenderTarget,
            texture: backbuffer_handle,
            range: BarrierTextureRange::default(),
            queue_ownership: None,
        });

        let dsv = resources.access_view(
            &mut barrier_batch,
            Self::DEPTH_TEXTURE_NAME,
            BarrierSync::EARLY_DEPTH | BarrierSync::LATE_DEPTH,
            BarrierAccess::DEPTH_STENCIL_READ | BarrierAccess::DEPTH_STENCIL_WRITE,
            TextureLayout::DepthStencilReadWrite,
            true,
            &TextureViewInfo::default(),
            HistoryResourceEntry::Current,
        );

        std::mem::drop(barrier_batch);

        cmd_buffer.begin_render_pass(&RenderPassBeginInfo {
            render_targets: &[RenderTarget {
                view: &backbuffer,
                load_op: LoadOpColor::Clear(ClearColor::from_u32([0, 0, 0, 255])),
                store_op: StoreOp::Store,
                texture_layout: TextureLayout::RenderTarget,
            }],
            depth_stencil: Some(&DepthStencilAttachment {
                view: dsv.view(),
                load_op: LoadOpDepthStencil::Clear(ClearDepthStencilValue::DEPTH_ONE),
                store_op: StoreOp::Store,
                texture_layout: TextureLayout::DepthStencilReadWrite,
            }),
            query_range: None,
            resume_suspend: RenderPassResumeSuspend::empty(),
        });

        let pipeline: &Arc<GraphicsPipeline> = assets
            .get_graphics_pipeline(self.pipeline)
            .expect("Pipeline is not compiled yet");
        cmd_buffer.set_pipeline(PipelineBinding::Graphics(&pipeline));
        cmd_buffer.set_viewports(&[Viewport {
            position: Vec2::new(0.0f32, 0.0f32),
            extent: Vec2::new(width as f32, height as f32),
            min_depth: 0.0f32,
            max_depth: 1.0f32,
        }]);
        cmd_buffer.set_scissors(&[Scissor {
            position: Vec2I::new(0, 0),
            extent: Vec2UI::new(width, height),
        }]);

        let drawables = scene.static_drawables();
        let parts = &view.drawable_parts;
        for part in parts {
            let drawable = &drawables[part.drawable_index];
            /*cmd_buffer.set_push_constant_data(
                &[Matrix4::from(drawable.transform)],
            );*/
            let model = assets.get_model(drawable.model);
            if model.is_none() {
                log::debug!("Skipping draw because of missing model");
                continue;
            }
            let model = model.unwrap();
            let mesh = assets.get_mesh(model.mesh_handle());
            if mesh.is_none() {
                log::debug!("Skipping draw because of missing mesh");
                continue;
            }
            let mesh = mesh.unwrap();
            debug_assert_eq!(mesh.attribute_flags, MeshAttributeFlags::NORMAL | MeshAttributeFlags::UV);
            let material_handle = model.material_handles()[part.part_index];
            let material = assets.get_material(material_handle);

            let mut push_consts = PushConsts::zeroed();
            push_consts.material_f0 = Vec3::new(0.04, 0.04, 0.04);
            match material {
                RendererMaterial::GltfPbr {
                    albedo_texture, occlusion_roughness_metalness_texture, albedo_color, roughness_factor, metalness_factor
                } => {
                    let albedo_texture = albedo_texture.map(|handle| {
                        assets.get_texture(handle)
                    }).unwrap_or(assets.get_placeholder_texture_white());
                    let albedo_view = &albedo_texture.view;
                    cmd_buffer.bind_sampling_view(
                        BindingFrequency::Frequent,
                        0,
                        albedo_view,
                        TextureLayout::Sampled,
                    );
                    let occlusion_roughness_metalness_texture = occlusion_roughness_metalness_texture.map(|handle| {
                        assets.get_texture(handle)
                    }).unwrap_or(assets.get_placeholder_texture_white());
                    let roughness_metalness_view = &occlusion_roughness_metalness_texture.view;
                    cmd_buffer.bind_sampling_view(
                        BindingFrequency::Frequent,
                        1,
                        roughness_metalness_view,
                        TextureLayout::Sampled,
                    );
                    push_consts.roughness_factor = *roughness_factor;
                    push_consts.metalness_factor = *metalness_factor;
                    push_consts.material_albedo_color = *albedo_color;
                }
                _ => unimplemented!()
            }
            let range = &mesh.parts[part.part_index];

            let push_consts_ubo = cmd_buffer.upload_dynamic_data(device, &[push_consts], BufferUsage::CONSTANT).unwrap();
            cmd_buffer.bind_uniform_buffer(BindingFrequency::VeryFrequent, 1, BufferRef::Transient(&push_consts_ubo), 0, WHOLE_BUFFER);

            let model_data = cmd_buffer.upload_dynamic_data(device,
                                                            &[Matrix4::from(drawable.transform)],
                BufferUsage::CONSTANT).unwrap();
            cmd_buffer.bind_uniform_buffer(BindingFrequency::VeryFrequent, 0, BufferRef::Transient(&model_data), 0, WHOLE_BUFFER);
            cmd_buffer.finish_binding();

            cmd_buffer.set_vertex_buffer(
                0,
                BufferRef::Regular(mesh.vertex_positions.buffer()),
                mesh.vertex_positions.offset() as u64,
            );
            cmd_buffer.set_vertex_buffer(
                1,
                BufferRef::Regular(mesh.vertex_attributes.buffer()),
                mesh.vertex_attributes.offset() as u64,
            );
            if let Some(indices) = mesh.indices.as_ref() {
                cmd_buffer.set_index_buffer(
                    BufferRef::Regular(indices.buffer()),
                    indices.offset() as u64,
                    IndexFormat::U32,
                );
                cmd_buffer.draw_indexed(range.count, 1, range.start, 0, 0);
            } else {
                cmd_buffer.draw(range.count, 1, range.start, 1);
            }
        }
        cmd_buffer.end_render_pass();

        cmd_buffer.barrier(&[Barrier::RawTextureBarrier {
            old_sync: BarrierSync::RENDER_TARGET,
            new_sync: BarrierSync::empty(),
            old_access: BarrierAccess::RENDER_TARGET_WRITE,
            new_access: BarrierAccess::empty(),
            old_layout: TextureLayout::RenderTarget,
            new_layout: TextureLayout::Present,
            texture: backbuffer_handle,
            queue_ownership: None,
            range: BarrierTextureRange::default(),
        }]);
    }

    pub(crate) fn recreate_swapchain(
        &mut self,
        new_swapchain: &mut Swapchain,
        resources: &mut RendererResources,
    ) {
        resources.create_texture(
            Self::DEPTH_TEXTURE_NAME,
            &TextureInfo {
                dimension: TextureDimension::Dim2D,
                format: Format::D32,
                width: new_swapchain.width(),
                height: new_swapchain.height(),
                depth: 1,
                mip_levels: 1,
                array_length: 1,
                samples: SampleCount::Samples1,
                usage: TextureUsage::DEPTH_STENCIL,
                supports_srgb: false,
            },
            false,
        );
    }
}
