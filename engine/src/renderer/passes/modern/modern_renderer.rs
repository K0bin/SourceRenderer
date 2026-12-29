use bytemuck::{Pod, Zeroable};
use smallvec::SmallVec;
use sourcerenderer_core::{Matrix4, Vec2, Vec2UI, Vec3, Vec3UI, Vec4};
use std::sync::Arc;

use super::acceleration_structure_update::AccelerationStructureUpdatePass;
use super::clustering::ClusteringPass;
use super::draw_prep::DrawPrepPass;
use super::hi_z::HierarchicalZPass;
use super::light_binning::LightBinningPass;
use super::rt_shadows::RTShadowPass;
use super::sharpen::SharpenPass;
use super::ssao::SsaoPass;
use super::taa::TAAPass;
use super::visibility_buffer::VisibilityBufferPass;
use crate::graphics::{BindingFrequency, BufferRef, BufferUsage, CommandBuffer, Device, GraphicsContext, QueueType, Sampler, Swapchain, SwapchainError, TextureInfo, WHOLE_BUFFER};
use crate::renderer::asset::{RendererAssets, RendererAssetsReadOnly};
use crate::renderer::passes::modern::gpu_scene::SceneBuffers;
use crate::renderer::render_path::{
    FrameInfo, RenderPassParameters, RenderPath, RenderPathResult, SceneInfo,
};
use crate::renderer::renderer_resources::RendererResources;

pub struct ModernRenderer {
    device: Arc<Device>,
    clustering_pass: ClusteringPass,
    light_binning_pass: LightBinningPass,
    geometry_draw_prep: DrawPrepPass,
    geometry_pass: super::super::web::GeometryPass,
}

enum AntiAliasing {
    TAA { taa: TAAPass, sharpen: SharpenPass },
}

unsafe impl Send for AntiAliasing {}
unsafe impl Sync for AntiAliasing {}

pub struct RTPasses {
    acceleration_structure_update: AccelerationStructureUpdatePass,
    shadows: RTShadowPass,
}

#[derive(Clone, Copy, Zeroable, Pod)]
#[repr(C)]
struct CameraBuffer {
    view_proj: Matrix4,
    inv_proj: Matrix4,
    view: Matrix4,
    proj: Matrix4,
    inv_view: Matrix4,
    position: Vec4,
    inv_proj_view: Matrix4,
    z_near: f32,
    z_far: f32,
    aspect_ratio: f32,
    fov: f32,
}

impl ModernRenderer {
    #[allow(unused)]
    pub fn new(
        device: &Arc<crate::graphics::Device>,
        swapchain: &crate::graphics::Swapchain,
        context: &mut GraphicsContext,
        resources: &mut RendererResources,
        assets: &RendererAssets,
    ) -> Self {
        let mut init_cmd_buffer = context.get_command_buffer(QueueType::Graphics);
        let resolution = Vec2UI::new(swapchain.width(), swapchain.height());

        let clustering = ClusteringPass::new(resources, assets);
        let light_binning = LightBinningPass::new(resources, assets);
        let ssao = SsaoPass::new(device, resources, assets, resolution, true);
        let rt_passes = (device.supports_ray_tracing_pipeline() && false).then(|| RTPasses {
            acceleration_structure_update: AccelerationStructureUpdatePass::new(
                device,
                &mut init_cmd_buffer,
            ),
            shadows: RTShadowPass::new(resolution, resources, assets),
        });
        let visibility_buffer = VisibilityBufferPass::new(resolution, resources, assets);
        let draw_prep = DrawPrepPass::new(resources, assets);
        let hi_z_pass = HierarchicalZPass::new(
            device,
            resources,
            assets,
            &mut init_cmd_buffer,
            VisibilityBufferPass::DEPTH_TEXTURE_NAME,
        );

        let geometry_pass = super::super::web::GeometryPass::new(
            device,
            assets,
            swapchain,
            &mut init_cmd_buffer,
            resources,
        );

        device.flush();

        device.submit(QueueType::Graphics, init_cmd_buffer.finish());
        let c_device = device.clone();
        let task_pool = bevy_tasks::ComputeTaskPool::get();
        task_pool
            .spawn(async move {
                crate::autoreleasepool(|| {
                    c_device.flush();
                })
            })
            .detach();

        Self {
            device: device.clone(),
            clustering_pass: clustering,
            light_binning_pass: light_binning,
            geometry_draw_prep: draw_prep,
            geometry_pass,
        }
    }

    fn setup_frame(
        &self,
        cmd_buf: &mut CommandBuffer,
        scene: &SceneInfo,
        swapchain: &Swapchain,
        linear_sampler: &Sampler,
        nearest_sampler: &Sampler,
        gpu_scene_buffers: SceneBuffers,
        camera_buffer: BufferRef,
        camera_history_buffer: BufferRef,
        rendering_resolution: &Vec2UI,
        frame: u64,
    ) {
        let view = &scene.scene.views()[scene.active_view_index];

        cmd_buf.bind_uniform_buffer(BindingFrequency::Frame, 0, camera_buffer, 0, WHOLE_BUFFER);
        cmd_buf.bind_sampler(BindingFrequency::Frame, 1, linear_sampler);
        cmd_buf.bind_sampler(BindingFrequency::Frame, 2, nearest_sampler);

        cmd_buf.bind_uniform_buffer(
            BindingFrequency::Frame,
            3,
            camera_history_buffer,
            0,
            WHOLE_BUFFER,
        );

        cmd_buf.bind_storage_buffer(
            BindingFrequency::Frame,
            4,
            BufferRef::Transient(&gpu_scene_buffers.buffer),
            gpu_scene_buffers.scene_buffer.offset,
            gpu_scene_buffers.scene_buffer.length,
        );
        cmd_buf.bind_storage_buffer(
            BindingFrequency::Frame,
            5,
            BufferRef::Transient(&gpu_scene_buffers.buffer),
            gpu_scene_buffers.draws_buffer.offset,
            gpu_scene_buffers.draws_buffer.length,
        );
        cmd_buf.bind_storage_buffer(
            BindingFrequency::Frame,
            6,
            BufferRef::Transient(&gpu_scene_buffers.buffer),
            gpu_scene_buffers.meshes_buffer.offset,
            gpu_scene_buffers.meshes_buffer.length,
        );
        cmd_buf.bind_storage_buffer(
            BindingFrequency::Frame,
            7,
            BufferRef::Transient(&gpu_scene_buffers.buffer),
            gpu_scene_buffers.drawables_buffer.offset,
            gpu_scene_buffers.drawables_buffer.length,
        );
        cmd_buf.bind_storage_buffer(
            BindingFrequency::Frame,
            8,
            BufferRef::Transient(&gpu_scene_buffers.buffer),
            gpu_scene_buffers.parts_buffer.offset,
            gpu_scene_buffers.parts_buffer.length,
        );
        cmd_buf.bind_storage_buffer(
            BindingFrequency::Frame,
            9,
            BufferRef::Transient(&gpu_scene_buffers.buffer),
            gpu_scene_buffers.materials_buffer.offset,
            gpu_scene_buffers.materials_buffer.length,
        );
        cmd_buf.bind_storage_buffer(
            BindingFrequency::Frame,
            10,
            BufferRef::Transient(&gpu_scene_buffers.buffer),
            gpu_scene_buffers.lights_buffer.offset,
            gpu_scene_buffers.lights_buffer.length,
        );
        cmd_buf.bind_storage_buffer(
            BindingFrequency::Frame,
            11,
            scene.vertex_positions_buffer,
            0,
            WHOLE_BUFFER,
        );
        cmd_buf.bind_storage_buffer(
            BindingFrequency::Frame,
            12,
            scene.vertex_attributes_buffer,
            0,
            WHOLE_BUFFER,
        );
        cmd_buf.bind_storage_buffer(
            BindingFrequency::Frame,
            13,
            scene.index_buffer,
            0,
            WHOLE_BUFFER,
        );
        let cluster_count = self.clustering_pass.cluster_count();
        let cluster_z_scale = (cluster_count.z as f32) / (view.far_plane / view.near_plane).log2();
        let cluster_z_bias = -(cluster_count.z as f32) * (view.near_plane).log2()
            / (view.far_plane / view.near_plane).log2();

        //let cascades = self.shadow_map_pass.cascades();
        let mut gpu_cascade_data: [ShadowCascade; 5] = Default::default();
        /*for i in 0..cascades.len() {
            let gpu_cascade = &mut gpu_cascade_data[i];
            let cascade = &cascades[i];
            gpu_cascade.light_mat = cascade.view_proj;
            gpu_cascade.z_max = cascade.z_max;
            gpu_cascade.z_min = cascade.z_min;
        }*/

        #[repr(C)]
        #[derive(Debug, Clone, Default, Copy, Zeroable, Pod)]
        struct ShadowCascade {
            light_mat: Matrix4,
            z_min: f32,
            z_max: f32,
            _padding: [u32; 2],
        }

        #[repr(C)]
        #[derive(Debug, Clone, Copy, Zeroable, Pod)]
        struct SetupBuffer {
            point_light_count: u32,
            directional_light_count: u32,
            cluster_z_bias: f32,
            cluster_z_scale: f32,
            cluster_count: Vec3UI,
            _padding0: u32,
            swapchain_transform: Matrix4,
            halton_point: Vec2,
            rt_size: Vec2UI,
            cascades: [ShadowCascade; 5],
            cascade_count: u32,
            frame: u32,
            _padding1: u32,
            _padding2: u32,
        }

        let setup_buffer = cmd_buf
            .upload_dynamic_data(
                &self.device,
                &[SetupBuffer {
                    point_light_count: scene.scene.point_lights().len() as u32,
                    directional_light_count: scene.scene.directional_lights().len() as u32,
                    cluster_z_bias,
                    cluster_z_scale,
                    cluster_count,
                    swapchain_transform: swapchain.transform(),
                    halton_point: super::taa::scaled_halton_point(
                        rendering_resolution.x,
                        rendering_resolution.y,
                        (frame % 8) as u32 + 1,
                    ),
                    rt_size: *rendering_resolution,
                    cascade_count: 0,
                    cascades: gpu_cascade_data,
                    frame: frame as u32,
                    ..Zeroable::zeroed()
                }],
                BufferUsage::CONSTANT,
            )
            .unwrap();
        cmd_buf.bind_uniform_buffer(
            BindingFrequency::Frame,
            13,
            BufferRef::Transient(&setup_buffer),
            0,
            WHOLE_BUFFER,
        );
        #[repr(C)]
        #[derive(Debug, Clone, Copy, Zeroable, Pod)]
        struct PointLight {
            position: Vec3,
            intensity: f32,
            radius: f32,
        }
        let point_lights: SmallVec<[PointLight; 16]> = scene
            .scene
            .point_lights()
            .iter()
            .map(|l| PointLight {
                position: l.position,
                intensity: l.intensity,
                radius: l.intensity * 0.3,
            })
            .collect();
        let point_lights_buffer = cmd_buf
            .upload_dynamic_data(&self.device, &point_lights, BufferUsage::CONSTANT)
            .unwrap();
        cmd_buf.bind_uniform_buffer(
            BindingFrequency::Frame,
            14,
            BufferRef::Transient(&point_lights_buffer),
            0,
            WHOLE_BUFFER,
        );
        #[repr(C)]
        #[derive(Debug, Clone, Copy, Zeroable, Pod)]
        struct DirectionalLight {
            direction: Vec3,
            intensity: f32,
        }
        let directional_lights: SmallVec<[DirectionalLight; 16]> = scene
            .scene
            .directional_lights()
            .iter()
            .map(|l| DirectionalLight {
                direction: l.direction,
                intensity: l.intensity,
            })
            .collect();
        let directional_lights_buffer = cmd_buf
            .upload_dynamic_data(&self.device, &directional_lights, BufferUsage::CONSTANT)
            .unwrap();
        cmd_buf.bind_uniform_buffer(
            BindingFrequency::Frame,
            15,
            BufferRef::Transient(&directional_lights_buffer),
            0,
            WHOLE_BUFFER,
        );
    }
}

impl RenderPath for ModernRenderer {
    fn is_gpu_driven(&self) -> bool {
        true
    }

    fn write_occlusion_culling_results(&self, _frame: u64, _bitset: &mut Vec<u32>) {}

    fn on_swapchain_changed(&mut self, _swapchain: &Swapchain) {
        // TODO: resize render targets
    }

    fn is_ready(&self, assets: &RendererAssetsReadOnly) -> bool {
        self.clustering_pass.is_ready(assets)
            && self.light_binning_pass.is_ready(assets)
            && self.geometry_draw_prep.is_ready(assets)
            && self.geometry_pass.is_ready(assets)
    }

    #[profiling::function]
    fn render(
        &mut self,
        device: &Device,
        context: &mut GraphicsContext,
        swapchain: &mut Swapchain,
        scene: &SceneInfo,
        frame_info: &FrameInfo,
        resources: &mut RendererResources,
        assets: &RendererAssets,
    ) -> Result<RenderPathResult, SwapchainError> {
        let assets_read = assets.read();
        let mut cmd_buf = context.get_command_buffer(QueueType::Graphics);

        let main_view = &scene.scene.views()[scene.active_view_index];

        let camera_buffer = cmd_buf
            .upload_dynamic_data(
                device,
                &[CameraBuffer {
                    view_proj: main_view.proj_matrix * main_view.view_matrix,
                    inv_proj: main_view.proj_matrix.inverse(),
                    view: main_view.view_matrix,
                    proj: main_view.proj_matrix,
                    inv_view: main_view.view_matrix.inverse(),
                    position: Vec4::new(
                        main_view.camera_position.x,
                        main_view.camera_position.y,
                        main_view.camera_position.z,
                        1.0f32,
                    ),
                    inv_proj_view: (main_view.proj_matrix * main_view.view_matrix).inverse(),
                    z_near: main_view.near_plane,
                    z_far: main_view.far_plane,
                    aspect_ratio: main_view.aspect_ratio,
                    fov: main_view.camera_fov,
                }],
                BufferUsage::CONSTANT,
            )
            .unwrap();

        let camera_history_buffer = &camera_buffer;

        let scene_buffers =
            super::gpu_scene::upload(&mut cmd_buf, scene.scene, 0 /* TODO */, &assets_read);

        //self.shadow_map_pass.calculate_cascades(scene);

        self.setup_frame(
            &mut cmd_buf,
            scene,
            swapchain,
            resources.linear_sampler(),
            resources.nearest_sampler(),
            scene_buffers,
            BufferRef::Transient(&camera_buffer),
            BufferRef::Transient(camera_history_buffer),
            &Vec2UI::new(swapchain.width(), swapchain.height()),
            frame_info.frame,
        );

        let resolution = {
            let info = resources.texture_info(VisibilityBufferPass::BARYCENTRICS_TEXTURE_NAME);
            Vec2UI::new(info.width, info.height)
        };

        let params = RenderPassParameters {
            device: self.device.as_ref(),
            scene,
            resources,
            assets: &assets_read,
        };

        /*if let Some(rt_passes) = self.rt_passes.as_mut() {
            rt_passes
                .acceleration_structure_update
                .execute(&mut cmd_buf, &params);
        }
        self.hi_z_pass.execute(
            &mut cmd_buf,
            &params,
            VisibilityBufferPass::DEPTH_TEXTURE_NAME,
        );
        self.geometry_draw_prep.execute(&mut cmd_buf, &params);
        self.visibility_buffer.execute(&mut cmd_buf, &params);
        self.motion_vector_pass.execute(&mut cmd_buf, &params);
        self.clustering_pass
            .execute(&mut cmd_buf, &params, resolution, &camera_buffer);
        self.light_binning_pass
            .execute(&mut cmd_buf, &params, &camera_buffer);
        self.ssao.execute(
            &mut cmd_buf,
            &params,
            VisibilityBufferPass::DEPTH_TEXTURE_NAME,
            None,
            &camera_buffer,
            self.blue_noise.frame(frame_info.frame),
            self.blue_noise.sampler(),
            true,
        );
        if let Some(rt_passes) = self.rt_passes.as_mut() {
            let blue_noise = &self.blue_noise.frame(frame_info.frame);
            let blue_noise_sampler = &self.blue_noise.sampler();
            let acceleration_structure = rt_passes
                .acceleration_structure_update
                .acceleration_structure();
            rt_passes.shadows.execute(
                &mut cmd_buf,
                &params,
                VisibilityBufferPass::DEPTH_TEXTURE_NAME,
                acceleration_structure,
                blue_noise,
                blue_noise_sampler,
            );
        }
        self.shadow_map_pass.prepare(&mut cmd_buf, &params);

        self.shadow_map_pass.execute(&mut cmd_buf, &params);

        self.shading_pass.execute(&mut cmd_buf, &params);
        self.ssr_pass.execute(
            &mut cmd_buf,
            &params,
            ShadingPass::SHADING_TEXTURE_NAME,
            VisibilityBufferPass::DEPTH_TEXTURE_NAME,
            true,
        );
        self.compositing_pass
            .execute(&mut cmd_buf, &params, ShadingPass::SHADING_TEXTURE_NAME);

        let output_texture_name = match &mut self.anti_aliasing {
            AntiAliasing::TAA { taa, sharpen } => {
                taa.execute(
                    &mut cmd_buf,
                    &params,
                    CompositingPass::COMPOSITION_TEXTURE_NAME,
                    VisibilityBufferPass::DEPTH_TEXTURE_NAME,
                    None,
                    true,
                );
                sharpen.execute(&mut cmd_buf, &params);
                SharpenPass::SHAPENED_TEXTURE_NAME
            }
        };

        self.ui_pass
            .execute(&mut cmd_buf, &params, output_texture_name, &self.ui_data);

        let output_texture = params.resources.access_texture(
            &mut cmd_buf,
            output_texture_name,
            &BarrierTextureRange::default(),
            BarrierSync::COPY,
            BarrierAccess::COPY_READ,
            TextureLayout::CopySrc,
            false,
            HistoryResourceEntry::Current,
        );

        let backbuffer = swapchain.next_backbuffer()?;
        let backbuffer_handle = swapchain.backbuffer_handle(&backbuffer);

        let mut batch = cmd_buf.barrier_batch();
        batch.barrier(Barrier::RawTextureBarrier {
            old_sync: BarrierSync::empty(),
            new_sync: BarrierSync::COPY,
            old_access: BarrierAccess::empty(),
            new_access: BarrierAccess::COPY_WRITE,
            old_layout: TextureLayout::Undefined,
            new_layout: TextureLayout::CopyDst,
            texture: backbuffer_handle,
            range: BarrierTextureRange::default(),
            queue_ownership: None,
        });
        std::mem::drop(batch);
        cmd_buf.blit_to_handle(&*output_texture, 0, 0, backbuffer_handle, 0, 0);
        let mut batch = cmd_buf.barrier_batch();
        batch.barrier(Barrier::RawTextureBarrier {
            old_sync: BarrierSync::COPY,
            new_sync: BarrierSync::empty(),
            old_access: BarrierAccess::COPY_WRITE,
            new_access: BarrierAccess::empty(),
            old_layout: TextureLayout::CopyDst,
            new_layout: TextureLayout::Present,
            texture: backbuffer_handle,
            range: BarrierTextureRange::default(),
            queue_ownership: None,
        });
        std::mem::drop(batch);
        std::mem::drop(output_texture);*/

        let backbuffer = swapchain.next_backbuffer()?;
        let backbuffer_view = swapchain.backbuffer_view(&backbuffer);
        let backbuffer_handle = swapchain.backbuffer_handle(&backbuffer);
        self.geometry_pass.execute(
            &self.device,
            &mut cmd_buf,
            scene.scene,
            main_view,
            resources,
            &backbuffer_view,
            backbuffer_handle,
            swapchain.width(),
            swapchain.height(),
            &assets_read,
        );

        return Ok(RenderPathResult {
            cmd_buffer: cmd_buf.finish(),
            backbuffer: Some(backbuffer),
        });
    }

    fn recreate_swapchain(
        &mut self,
        _context: &mut GraphicsContext,
        _new_swapchain: &mut Swapchain,
        _resources: &mut RendererResources,
    ) {
        todo!()
    }
}
