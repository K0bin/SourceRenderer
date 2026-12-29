use std::sync::Arc;

use sourcerenderer_core::{Matrix4, Vec2, Vec2I, Vec2UI};

use crate::graphics::*;
use crate::renderer::asset::{GraphicsPipelineHandle, GraphicsPipelineInfo, MeshAttribute, PathPipelineShaderStage, RendererAssets, RendererAssetsReadOnly, RendererMaterial};
use crate::renderer::drawable::View;
use crate::renderer::renderer_resources::{HistoryResourceEntry, RendererResources};
use crate::renderer::renderer_scene::RendererScene;

pub struct GeometryPass {
    pipeline: GraphicsPipelineHandle,
    sampler: Arc<crate::graphics::Sampler>,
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

        let vs_path = crate::renderer::shader_path!("web_geometry.web.vert");
        let fs_path = crate::renderer::shader_path!("web_geometry.web.frag");
        let pipeline_info: GraphicsPipelineInfo = GraphicsPipelineInfo {
            vs: PathPipelineShaderStage::empty_spec_consts(&vs_path),
            fs: Some(PathPipelineShaderStage::empty_spec_consts(&fs_path)),
            primitive_type: PrimitiveType::Triangles,
            vertex_layout: VertexLayoutInfo {
                input_assembler: &[InputAssemblerElement {
                    binding: 0,
                    stride: std::mem::size_of::<f32>() * 3,
                    input_rate: InputRate::PerVertex,
                }, InputAssemblerElement {
                    binding: 1,
                    stride: std::mem::size_of::<f32>() * 3,
                    input_rate: InputRate::PerVertex,
                }, InputAssemblerElement {
                    binding: 2,
                    stride: std::mem::size_of::<f32>() * 2,
                    input_rate: InputRate::PerVertex,
                }, InputAssemblerElement {
                    binding: 3,
                    stride: std::mem::size_of::<u8>() * 4,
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
                        offset: 0,
                        format: Format::RGB32Float,
                    },
                    ShaderInputElement {
                        input_assembler_binding: 2, // UV
                        location_vk_mtl: 2,
                        semantic_name_d3d: String::from(""),
                        semantic_index_d3d: 0,
                        offset: 0,
                        format: Format::RG32Float,
                    },
                    ShaderInputElement {
                        input_assembler_binding: 0,
                        location_vk_mtl: 3,
                        semantic_name_d3d: String::from(""),
                        semantic_index_d3d: 0,
                        offset: 0,
                        format: Format::R32UInt,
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
            let material_handle = model.material_handles()[part.part_index];
            let material = assets.get_material(material_handle);
            match material {
                RendererMaterial::SimplePBR {
                    albedo: albedo_handle, ..
                } => {
                    let texture = albedo_handle.map(|handle| {
                        assets.get_texture(handle)
                    }).unwrap_or(assets.get_placeholder_texture_white());
                    let albedo_view = &texture.view;
                    cmd_buffer.bind_sampling_view(
                        BindingFrequency::Frequent,
                        0,
                        albedo_view,
                        TextureLayout::Sampled,
                    );
                }
            }
            let range = &mesh.parts[part.part_index];

            let model_data = cmd_buffer.upload_dynamic_data(device,
                                                            &[Matrix4::from(drawable.transform)],
                BufferUsage::CONSTANT).unwrap();
            cmd_buffer.bind_uniform_buffer(BindingFrequency::VeryFrequent, 0, BufferRef::Transient(&model_data), 0, WHOLE_BUFFER);
            cmd_buffer.finish_binding();

            cmd_buffer.set_vertex_buffer(
                0,
                BufferRef::Regular(mesh.attributes[MeshAttribute::Position as usize].buffer()),
                mesh.attributes[MeshAttribute::Position as usize].offset() as u64,
            );
            cmd_buffer.set_vertex_buffer(
                1,
                BufferRef::Regular(mesh.attributes[MeshAttribute::Normal as usize].buffer()),
                mesh.attributes[MeshAttribute::Normal as usize].offset() as u64,
            );
            cmd_buffer.set_vertex_buffer(
                2,
                BufferRef::Regular(mesh.attributes[MeshAttribute::UV as usize].buffer()),
                mesh.attributes[MeshAttribute::UV as usize].offset() as u64,
            );
            cmd_buffer.set_vertex_buffer(
                3,
                BufferRef::Regular(mesh.attributes[MeshAttribute::Color as usize].buffer()),
                mesh.attributes[MeshAttribute::Color as usize].offset() as u64,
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
