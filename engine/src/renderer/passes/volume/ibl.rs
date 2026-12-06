use std::cell::Ref;
use crate::asset::{AssetLoadPriority, AssetType, TextureHandle};
use crate::graphics::{BufferRef, CommandBuffer, MemoryUsage, PipelineBinding, Sampler, TextureView};
use crate::renderer::asset::{
    ComputePipelineHandle, PathPipelineShaderStage, RendererAssets, RendererAssetsReadOnly,
};
use crate::renderer::render_path::RenderPassParameters;
use crate::renderer::renderer_resources::{HistoryResourceEntry, RendererResources};
use sourcerenderer_core::gpu::{AddressMode, BarrierAccess, BarrierSync, BarrierTextureRange, BindingFrequency, BufferInfo, BufferUsage, Filter, Format, QueueSharingMode, SampleCount, SamplerInfo, TextureDimension, TextureInfo, TextureLayout, TexturePlane, TextureSwizzle, TextureUsage, TextureViewInfo, WHOLE_BUFFER};
use std::sync::Arc;
use smallvec::SmallVec;

pub struct ImageBasedLightingTextures {
    pub filtered_diffuse_environment_map_texture_name: &'static str,
    pub filtered_specular_environment_map_teture_name: &'static str,
    pub preintegration_nap_texture_name: &'static str,
}

pub struct ImageBasedLightingPreparation {
    handle: Option<TextureHandle>,
    repeat_sampler: Sampler,
    project_to_cube_pipeline: ComputePipelineHandle,
    prefilter_diffuse_pipeline: ComputePipelineHandle,
    prefilter_specular_pipeline: ComputePipelineHandle,
    preintegrate_pipeline: ComputePipelineHandle,
    prepared: bool,
    preintegration_lut_computed: bool, // TODO: Do this in the init buffer. tricky because of pipelines
}

impl ImageBasedLightingPreparation {
    const ENVIRONMENT_MAP_TEXTURE_NAME: &'static str = "EnvironmentMap";
    const FILTERED_DIFFUSE_ENVIRONMENT_MAP_TEXTURE_NAME: &'static str =
        "FilteredDiffuseEnvironmentMap";
    const FILTERED_SPECULAR_ENVIRONMENT_MAP_TEXTURE_NAME: &'static str =
        "FilteredSpecularEnvironmentMap";
    const PREINTEGRATION_MAP_TEXTURE_NAME: &'static str = "PreintegrationMap";

    const BLANK_FILTERED_DIFFUSE_ENVIRONMENT_MAP_TEXTURE_NAME: &'static str =
        "BlankFilteredDiffuseEnvironmentMap";
    const BLANK_FILTERED_SPECULAR_ENVIRONMENT_MAP_TEXTURE_NAME: &'static str =
        "BlankFilteredSpecularEnvironmentMap";

    pub(crate) fn new(
        device: &Arc<crate::graphics::Device>,
        assets: &RendererAssets,
        init_cmd_buffer: &mut crate::graphics::CommandBuffer,
        resources: &mut RendererResources,
    ) -> Self {
        resources.create_texture(
            Self::PREINTEGRATION_MAP_TEXTURE_NAME,
            &TextureInfo {
                dimension: TextureDimension::Dim2D,
                format: Format::RG16UNorm,
                width: 512,
                height: 512,
                depth: 1u32,
                mip_levels: 1u32,
                array_length: 1u32,
                samples: SampleCount::Samples1,
                usage: TextureUsage::SAMPLED | TextureUsage::STORAGE,
                supports_srgb: false,
            },
            false,
        );

        let repeat_sampler = device.create_sampler(&SamplerInfo {
            mag_filter: Filter::Linear,
            min_filter: Filter::Linear,
            mip_filter: Filter::Linear,
            address_mode_u: AddressMode::Repeat,
            address_mode_v: AddressMode::Repeat,
            address_mode_w: AddressMode::Repeat,
            mip_bias: 0.0,
            max_anisotropy: 0.0,
            compare_op: None,
            min_lod: 0.0,
            max_lod: None,
        }, Some("IBL Repeat Sampler"));

        let project_to_pipeline_shader_path = crate::renderer::shader_path!("project_equirectangular.comp");
        let prefilter_diffuse_shader_path = crate::renderer::shader_path!("prefilter_env_map_diffuse.comp");
        let prefilter_env_map_specular_shader_path = crate::renderer::shader_path!("prefilter_env_map_specular.comp");
        let preintegrate_brdf_path = crate::renderer::shader_path!("preintegrate_brdf.comp");
        let project_to_cube_pipeline = assets.request_compute_pipeline(
            PathPipelineShaderStage::empty_spec_consts(&project_to_pipeline_shader_path),
        );
        let prefilter_diffuse_pipeline = assets.request_compute_pipeline(
            PathPipelineShaderStage::empty_spec_consts(&prefilter_diffuse_shader_path),
        );
        let prefilter_specular_pipeline = assets.request_compute_pipeline(
            PathPipelineShaderStage::empty_spec_consts(&prefilter_env_map_specular_shader_path),
        );
        let preintegrate_pipeline = assets.request_compute_pipeline(
            PathPipelineShaderStage::empty_spec_consts(&preintegrate_brdf_path),
        );

        Self::prepare_blank(init_cmd_buffer, resources);

        Self {
            handle: None,
            repeat_sampler,
            project_to_cube_pipeline,
            prefilter_diffuse_pipeline,
            prefilter_specular_pipeline,
            preintegrate_pipeline,
            prepared: false,
            preintegration_lut_computed: false,
        }
    }

    fn calculate_preintegration_lut(
        &mut self,
        cmd_buffer: &mut CommandBuffer,
        pass_params: &mut RenderPassParameters<'_>,
    ) {
        cmd_buffer.begin_label("Calculate integration LUT");

        let lut = pass_params.resources.access_view(
            cmd_buffer,
            Self::PREINTEGRATION_MAP_TEXTURE_NAME,
            BarrierSync::COMPUTE_SHADER,
            BarrierAccess::STORAGE_WRITE,
            TextureLayout::Storage,
            true,
            &TextureViewInfo::default(),
            HistoryResourceEntry::Current,
        );

        let pipeline = pass_params
            .assets
            .get_compute_pipeline(self.preintegrate_pipeline)
            .unwrap();
        cmd_buffer.set_pipeline(PipelineBinding::Compute(pipeline));

        cmd_buffer.bind_storage_texture(BindingFrequency::VeryFrequent, 0u32, lut.view());
        cmd_buffer.finish_binding();
        cmd_buffer.dispatch((512 + 7) / 8, (512 + 7) / 8, 6);
        cmd_buffer.end_label();
    }

    pub fn is_ready(&self, assets: &RendererAssetsReadOnly) -> bool {
        assets
            .get_compute_pipeline(self.preintegrate_pipeline)
            .is_some()
            && assets
                .get_compute_pipeline(self.prefilter_diffuse_pipeline)
                .is_some()
            && assets
                .get_compute_pipeline(self.prefilter_specular_pipeline)
                .is_some()
            && assets
                .get_compute_pipeline(self.project_to_cube_pipeline)
                .is_some()
    }

    pub(crate) fn set_hdri(&mut self, assets: &RendererAssets, path: Option<&str>) {
        if path.is_none() {
            self.handle = None;
            self.prepared = false;
            return;
        }

        let (ibl_map_handle, _) = assets.asset_manager().request_asset(
            path.unwrap(),
            AssetType::Texture,
            AssetLoadPriority::Normal,
        );
        let texture_handle = TextureHandle::from(ibl_map_handle);
        if self.handle == Some(texture_handle) {
            return;
        }
        self.handle = Some(texture_handle);
        self.prepared = false;
    }

    fn deproject_env_map(
        &mut self,
        cmd_buffer: &mut CommandBuffer,
        pass_params: &mut RenderPassParameters<'_>,
    ) {
        pass_params
            .resources
            .destroy_texture(Self::ENVIRONMENT_MAP_TEXTURE_NAME);
        pass_params
            .resources
            .destroy_texture(Self::FILTERED_DIFFUSE_ENVIRONMENT_MAP_TEXTURE_NAME);
        pass_params
            .resources
            .destroy_texture(Self::FILTERED_SPECULAR_ENVIRONMENT_MAP_TEXTURE_NAME);

        cmd_buffer.begin_label("Environment Map deprojecting");
        let texture = pass_params.assets.get_texture_opt(self.handle.unwrap());
        let texture = texture.unwrap();
        let info = texture.view.texture().unwrap().info();

        // The height of the projected map has to cover a side, half of the top and half of the bottom.
        let size = info.height / 2;
        let mips = (32 - size.leading_zeros()).max(1);

        pass_params.resources.create_texture(
            Self::ENVIRONMENT_MAP_TEXTURE_NAME,
            &TextureInfo {
                dimension: TextureDimension::Cube,
                format: Format::RGBA16Float,
                width: size,
                height: size,
                depth: 1u32,
                mip_levels: mips,
                array_length: 1u32,
                samples: SampleCount::Samples1,
                usage: TextureUsage::SAMPLED | TextureUsage::STORAGE,
                supports_srgb: false,
            },
            false,
        );

        let pipeline = pass_params
            .assets
            .get_compute_pipeline(self.project_to_cube_pipeline)
            .unwrap();
        cmd_buffer.set_pipeline(PipelineBinding::Compute(pipeline));

        let cube_accessor = pass_params.resources.access_texture(
            cmd_buffer,
            Self::ENVIRONMENT_MAP_TEXTURE_NAME,
            &BarrierTextureRange {
                base_array_layer: 0,
                base_mip_level: 0,
                mip_level_length: mips,
                array_layer_length: 1
            },
            BarrierSync::COMPUTE_SHADER,
            BarrierAccess::STORAGE_WRITE,
            TextureLayout::Storage,
            true,
            HistoryResourceEntry::Current,
        );

        let counter_buffer = cmd_buffer.create_temporary_buffer(&BufferInfo {
            size: 8,
            usage: BufferUsage::STORAGE,
            sharing_mode: QueueSharingMode::Exclusive,
        }, MemoryUsage::GPUMemory).unwrap();

        cmd_buffer.flush_barriers();
        std::mem::drop(cube_accessor);

        let mut mip_views = SmallVec::<[Ref<Arc<TextureView>>; 11]>::with_capacity(mips as usize);
        assert!(mips < 11);
        for i in 0..mips {
            // Repeat this as a hack around the lazy view creation. Need to overhaul that.
            // Can't hold any references at first, because later mips will create new views.
            pass_params.resources.get_view(
                Self::ENVIRONMENT_MAP_TEXTURE_NAME,
                &TextureViewInfo {
                    base_array_layer: 0,
                    base_mip_level: i,
                    mip_level_length: 1,
                    array_layer_length: 6,
                    ..Default::default()
                },
                HistoryResourceEntry::Current,
            );
        }
        for i in 0..mips {
            mip_views.push(pass_params.resources.get_view(
                Self::ENVIRONMENT_MAP_TEXTURE_NAME,
                &TextureViewInfo {
                    base_array_layer: 0,
                    base_mip_level: i,
                    mip_level_length: 1,
                    array_layer_length: 6,
                    ..Default::default()
                },
                HistoryResourceEntry::Current,
            ));
        }
        let mip_view_refs: SmallVec<[&TextureView; 11]> = mip_views.iter().map(|view| &***view).collect();

        cmd_buffer.bind_sampling_view(
            BindingFrequency::VeryFrequent,
            0u32,
            &texture.view,
        );
        cmd_buffer.bind_storage_view_array(BindingFrequency::VeryFrequent, 1u32, &mip_view_refs);
        cmd_buffer.bind_sampler(BindingFrequency::VeryFrequent, 2u32, &self.repeat_sampler);
        cmd_buffer.bind_storage_buffer(BindingFrequency::VeryFrequent, 3u32, BufferRef::Transient(&counter_buffer), 0, WHOLE_BUFFER);
        cmd_buffer.finish_binding();
        cmd_buffer.dispatch((size + 63) >> 6, (size + 63) >> 6, 6);
        cmd_buffer.end_label();
    }

    fn filter_env_map(
        &mut self,
        cmd_buffer: &mut CommandBuffer,
        pass_params: &mut RenderPassParameters<'_>,
    ) {
        cmd_buffer.begin_label("Environment Map prefiltering");
        let mut info = pass_params
            .resources
            .texture_info(Self::ENVIRONMENT_MAP_TEXTURE_NAME)
            .clone();

        pass_params.resources.create_texture(
            Self::FILTERED_DIFFUSE_ENVIRONMENT_MAP_TEXTURE_NAME,
            &info,
            false,
        );

        info.mip_levels = 32u32 - u32::leading_zeros(info.width);
        pass_params.resources.create_texture(
            Self::FILTERED_SPECULAR_ENVIRONMENT_MAP_TEXTURE_NAME,
            &info,
            false,
        );

        let pipeline = pass_params
            .assets
            .get_compute_pipeline(self.prefilter_diffuse_pipeline)
            .unwrap();
        cmd_buffer.set_pipeline(PipelineBinding::Compute(pipeline));

        let cube = pass_params.resources.access_view(
            cmd_buffer,
            Self::ENVIRONMENT_MAP_TEXTURE_NAME,
            BarrierSync::COMPUTE_SHADER,
            BarrierAccess::SAMPLING_READ,
            TextureLayout::Sampled,
            false,
            &TextureViewInfo {
                array_layer_length: 6,
                ..Default::default()
            },
            HistoryResourceEntry::Current,
        );
        let filtered_cube = pass_params.resources.access_view(
            cmd_buffer,
            Self::FILTERED_DIFFUSE_ENVIRONMENT_MAP_TEXTURE_NAME,
            BarrierSync::COMPUTE_SHADER,
            BarrierAccess::STORAGE_WRITE,
            TextureLayout::Storage,
            true,
            &TextureViewInfo {
                array_layer_length: 6,
                ..Default::default()
            },
            HistoryResourceEntry::Current,
        );
        cmd_buffer.bind_sampling_view(
            BindingFrequency::VeryFrequent,
            0u32,
            cube.view(),
        );
        cmd_buffer.bind_storage_texture(BindingFrequency::VeryFrequent, 1u32, filtered_cube.view());
        cmd_buffer.finish_binding();
        cmd_buffer.dispatch((info.width + 7) / 8, (info.height + 7) / 8, 6);

        let pipeline = pass_params
            .assets
            .get_compute_pipeline(self.prefilter_specular_pipeline)
            .unwrap();
        cmd_buffer.set_pipeline(PipelineBinding::Compute(pipeline));

        let texture_temp = pass_params.resources.access_texture(
            cmd_buffer,
            Self::FILTERED_SPECULAR_ENVIRONMENT_MAP_TEXTURE_NAME,
            &BarrierTextureRange {
                base_mip_level: 0u32,
                mip_level_length: info.mip_levels,
                base_array_layer: 0u32,
                array_layer_length: 1u32,
            },
            BarrierSync::COMPUTE_SHADER,
            BarrierAccess::STORAGE_WRITE,
            TextureLayout::Storage,
            true,
            HistoryResourceEntry::Current,
        );

        cmd_buffer.flush_barriers();
        std::mem::drop(texture_temp);

        cmd_buffer.bind_sampling_view(
            BindingFrequency::VeryFrequent,
            0u32,
            cube.view(),
        );

        for i in 0..info.mip_levels {
            cmd_buffer.set_push_constant_data(
                &[(1.0f32 / ((info.mip_levels - 1u32) as f32)) * (i as f32)],
            );
            let output_view = pass_params.resources.get_view(
                Self::FILTERED_SPECULAR_ENVIRONMENT_MAP_TEXTURE_NAME,
                &TextureViewInfo {
                    mip_level_length: 1,
                    array_layer_length: 6,
                    base_array_layer: 0,
                    base_mip_level: i,
                    format: None,
                    plane: TexturePlane::Primary,
                    swizzle: TextureSwizzle::default(),
                },
                HistoryResourceEntry::Current,
            );
            cmd_buffer.bind_storage_texture(BindingFrequency::VeryFrequent, 1u32, &output_view);
            cmd_buffer.finish_binding();
            cmd_buffer.dispatch(((info.width >> i) + 7) / 8, ((info.height >> i) + 7) / 8, 6);
        }

        cmd_buffer.end_label();
    }

    fn prepare_blank(cmd_buffer: &mut CommandBuffer, resources: &mut RendererResources) {
        let mut info = TextureInfo {
            dimension: TextureDimension::Cube,
            format: Format::RGBA8UNorm,
            width: 16,
            height: 16,
            depth: 1u32,
            mip_levels: 1u32,
            array_length: 1u32,
            samples: SampleCount::Samples1,
            usage: TextureUsage::SAMPLED | TextureUsage::STORAGE | TextureUsage::COPY_DST,
            supports_srgb: false,
        };

        resources.create_texture(
            Self::BLANK_FILTERED_DIFFUSE_ENVIRONMENT_MAP_TEXTURE_NAME,
            &info,
            false,
        );

        info.mip_levels = 32u32 - u32::leading_zeros(info.width);
        resources.create_texture(
            Self::BLANK_FILTERED_SPECULAR_ENVIRONMENT_MAP_TEXTURE_NAME,
            &info,
            false,
        );

        let diffuse = resources.access_texture(
            cmd_buffer,
            Self::BLANK_FILTERED_DIFFUSE_ENVIRONMENT_MAP_TEXTURE_NAME,
            &BarrierTextureRange {
                base_array_layer: 0u32,
                base_mip_level: 0u32,
                mip_level_length: 1u32,
                array_layer_length: 1u32,
            },
            BarrierSync::COPY,
            BarrierAccess::COPY_WRITE,
            TextureLayout::CopyDst,
            true,
            HistoryResourceEntry::Current,
        );
        let specular = resources.access_texture(
            cmd_buffer,
            Self::BLANK_FILTERED_SPECULAR_ENVIRONMENT_MAP_TEXTURE_NAME,
            &BarrierTextureRange {
                base_array_layer: 0u32,
                base_mip_level: 0u32,
                mip_level_length: info.mip_levels,
                array_layer_length: 1u32,
            },
            BarrierSync::COPY,
            BarrierAccess::COPY_WRITE,
            TextureLayout::CopyDst,
            true,
            HistoryResourceEntry::Current,
        );
        cmd_buffer.flush_barriers();

        cmd_buffer.copy_clear_texture(diffuse.texture(), 0, 0, [0u32, 0u32, 0u32, 0u32]);
        for mip in 0..info.mip_levels {
            cmd_buffer.copy_clear_texture(specular.texture(), 0, mip, [0u32, 0u32, 0u32, 0u32]);
        }
    }

    pub fn execute(
        &mut self,
        cmd_buffer: &mut CommandBuffer,
        pass_params: &mut RenderPassParameters<'_>,
    ) {
        cmd_buffer.clear_all_bindings(BindingFrequency::Frequent);
        cmd_buffer.clear_all_bindings(BindingFrequency::VeryFrequent);

        if !self.preintegration_lut_computed {
            self.calculate_preintegration_lut(cmd_buffer, pass_params);
            self.preintegration_lut_computed = true;
        }

        let texture_ready = self
            .handle
            .map(|handle| pass_params.assets.get_texture_opt(handle).is_some())
            .unwrap_or(false); // If we have no texture, we don't need to do any work here.
        if !texture_ready || self.prepared {
            return;
        }
        log::error!("DEPROJ DEPROJ DEPROJ");
        self.deproject_env_map(cmd_buffer, pass_params);
        //self.filter_env_map(cmd_buffer, pass_params);
        //self.prepared = true;
    }

    pub fn get_texture(&self) -> ImageBasedLightingTextures {
        if self.handle.is_none() {
            ImageBasedLightingTextures {
                filtered_diffuse_environment_map_texture_name:
                    Self::BLANK_FILTERED_DIFFUSE_ENVIRONMENT_MAP_TEXTURE_NAME,
                filtered_specular_environment_map_teture_name:
                    Self::BLANK_FILTERED_SPECULAR_ENVIRONMENT_MAP_TEXTURE_NAME,
                preintegration_nap_texture_name: Self::PREINTEGRATION_MAP_TEXTURE_NAME,
            }
        } else {
            ImageBasedLightingTextures {
                filtered_diffuse_environment_map_texture_name:
                    Self::FILTERED_DIFFUSE_ENVIRONMENT_MAP_TEXTURE_NAME,
                filtered_specular_environment_map_teture_name:
                    Self::FILTERED_SPECULAR_ENVIRONMENT_MAP_TEXTURE_NAME,
                preintegration_nap_texture_name: Self::PREINTEGRATION_MAP_TEXTURE_NAME,
            }
        }
    }
}
