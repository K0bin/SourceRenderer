use std::collections::HashMap;
use std::collections::hash_map::Iter;
use std::sync::Arc;

use smallvec::SmallVec;

use super::*;
use crate::asset::*;
use crate::graphics::{
    BufferSlice, ComputePipeline, GraphicsContext, GraphicsPipeline, MeshGraphicsPipeline,
    RayTracingPipeline,
};
use crate::{RwLock, RwLockReadGuard};
// The parking lot variant is fair (write-preferring) and consistent across platforms.

pub enum RendererAssetWithHandle {
    Texture(TextureHandle, RendererTexture),
    Material(MaterialHandle, RendererMaterial),
    Model(ModelHandle, RendererModel),
    Mesh(MeshHandle, RendererMesh),
    Shader(ShaderHandle, RendererShader),
    MeshGraphicsPipeline(MeshGraphicsPipelineHandle, RendererMeshGraphicsPipeline),
    GraphicsPipeline(GraphicsPipelineHandle, RendererGraphicsPipeline),
    ComputePipeline(ComputePipelineHandle, RendererComputePipeline),
    RayTracingPipeline(RayTracingPipelineHandle, RendererRayTracingPipeline),
}

impl RendererAssetWithHandle {
    #[inline]
    pub fn asset_type(&self) -> AssetType {
        match self {
            RendererAssetWithHandle::Texture(_, _) => AssetType::Texture,
            RendererAssetWithHandle::Mesh(_, _) => AssetType::Mesh,
            RendererAssetWithHandle::Model(_, _) => AssetType::Model,
            RendererAssetWithHandle::Material(_, _) => AssetType::Material,
            RendererAssetWithHandle::Shader(_, _) => AssetType::Shader,
            RendererAssetWithHandle::MeshGraphicsPipeline(_, _) => AssetType::MeshGraphicsPipeline,
            RendererAssetWithHandle::GraphicsPipeline(_, _) => AssetType::GraphicsPipeline,
            RendererAssetWithHandle::ComputePipeline(_, _) => AssetType::ComputePipeline,
            RendererAssetWithHandle::RayTracingPipeline(_, _) => AssetType::RayTracingPipeline,
        }
    }

    #[inline]
    pub fn handle(&self) -> AssetHandle {
        match self {
            RendererAssetWithHandle::Texture(handle, _) => (*handle).into(),
            RendererAssetWithHandle::Mesh(handle, _) => (*handle).into(),
            RendererAssetWithHandle::Model(handle, _) => (*handle).into(),
            RendererAssetWithHandle::Material(handle, _) => (*handle).into(),
            RendererAssetWithHandle::Shader(handle, _) => (*handle).into(),
            RendererAssetWithHandle::MeshGraphicsPipeline(handle, _) => (*handle).into(),
            RendererAssetWithHandle::GraphicsPipeline(handle, _) => (*handle).into(),
            RendererAssetWithHandle::ComputePipeline(handle, _) => (*handle).into(),
            RendererAssetWithHandle::RayTracingPipeline(handle, _) => (*handle).into(),
        }
    }
}

pub struct RendererAssets {
    assets: RwLock<RendererAssetMaps>,
    placeholders: AssetPlaceholders,
    shader_manager: ShaderManager,
    asset_manager: Arc<AssetManager>,
    integrator: AssetIntegrator,
}

impl RendererAssets {
    pub(crate) fn new(
        device: &Arc<crate::graphics::Device>,
        asset_manager: &Arc<AssetManager>,
    ) -> Self {
        Self {
            assets: RwLock::new(RendererAssetMaps {
                textures: HashMap::new(),
                materials: HashMap::new(),
                meshes: HashMap::new(),
                models: HashMap::new(),
                shaders: HashMap::new(),
                graphics_pipelines: HashMap::new(),
                mesh_graphics_pipelines: HashMap::new(),
                compute_pipelines: HashMap::new(),
                ray_tracing_pipelines: HashMap::new(),
            }),
            placeholders: AssetPlaceholders::new(device),
            shader_manager: ShaderManager::new(device),
            asset_manager: asset_manager.clone(),
            integrator: AssetIntegrator::new(device),
        }
    }

    #[inline(always)]
    fn integrate_with_handle<T: Into<AssetHandle>>(
        &self,
        handle: T,
        asset_data: AssetData,
        priority: AssetLoadPriority,
    ) {
        let asset = {
            let assets = self.read();
            self.integrator
                .integrate(&assets, &self.shader_manager, handle, asset_data, priority)
        };
        if let Some(asset) = asset {
            self.add_final_asset_with_handle(asset);
        }
    }

    #[inline(always)]
    pub(crate) fn integrate(
        &self,
        asset_data: AssetData,
        priority: AssetLoadPriority,
    ) -> AssetHandle {
        let handle = self
            .asset_manager
            .reserve_handle_without_path(asset_data.asset_type());
        self.integrate_with_handle(handle, asset_data, priority);
        handle
    }

    #[inline(always)]
    fn add_final_asset_with_handle(&self, asset: RendererAssetWithHandle) -> bool {
        let mut assets = self.assets.write();
        self.asset_manager.notify_ready(asset.handle());
        match asset {
            RendererAssetWithHandle::Texture(handle, asset) => {
                assets.textures.insert(handle.into(), asset).is_some()
            }
            RendererAssetWithHandle::Material(handle, asset) => {
                assets.materials.insert(handle.into(), asset).is_some()
            }
            RendererAssetWithHandle::Model(handle, asset) => {
                assets.models.insert(handle.into(), asset).is_some()
            }
            RendererAssetWithHandle::Mesh(handle, asset) => {
                assets.meshes.insert(handle.into(), asset).is_some()
            }
            RendererAssetWithHandle::Shader(handle, asset) => {
                let already_existed = assets.shaders.insert(handle.into(), asset).is_some();
                if already_existed {
                    log::info!("Replacing shader and queuing pipelines for compilation");
                }
                std::mem::drop(assets);
                let assets_read = self.read();
                let compilations_queued = self
                    .shader_manager
                    .update_remaining_compilations(&assets_read);
                if compilations_queued != 0 {
                    log::info!("Queued {} pipelines for compilation", compilations_queued);
                }
                false
            }
            RendererAssetWithHandle::GraphicsPipeline(handle, asset) => assets
                .graphics_pipelines
                .insert(handle.into(), asset)
                .is_some(),
            RendererAssetWithHandle::MeshGraphicsPipeline(handle, asset) => assets
                .mesh_graphics_pipelines
                .insert(handle.into(), asset)
                .is_some(),
            RendererAssetWithHandle::ComputePipeline(handle, asset) => assets
                .compute_pipelines
                .insert(handle.into(), asset)
                .is_some(),
            RendererAssetWithHandle::RayTracingPipeline(handle, asset) => assets
                .ray_tracing_pipelines
                .insert(handle.into(), asset)
                .is_some(),
        }
    }

    #[inline(always)]
    pub(crate) fn request_graphics_pipeline(
        &self,
        info: &GraphicsPipelineInfo,
    ) -> GraphicsPipelineHandle {
        self.shader_manager
            .request_graphics_pipeline(&self.read(), info)
    }

    #[allow(unused)]
    #[inline(always)]
    pub(crate) fn request_mesh_graphics_pipeline(
        &self,
        info: &MeshGraphicsPipelineInfo,
    ) -> MeshGraphicsPipelineHandle {
        self.shader_manager
            .request_mesh_graphics_pipeline(&self.read(), info)
    }

    #[inline(always)]
    pub(crate) fn request_compute_pipeline(
        &self,
        shader: PathPipelineShaderStage,
    ) -> ComputePipelineHandle {
        self.shader_manager
            .request_compute_pipeline(&self.read(), shader)
    }

    #[inline(always)]
    pub(crate) fn request_ray_tracing_pipeline(
        &self,
        info: &RayTracingPipelineInfo,
    ) -> RayTracingPipelineHandle {
        self.shader_manager
            .request_ray_tracing_pipeline(&self.read(), info)
    }

    pub(crate) fn read<'a>(&'a self) -> RendererAssetsReadOnly<'a> {
        RendererAssetsReadOnly {
            asset_manager: &self.asset_manager,
            maps: self.assets.read(),
            placeholders: &self.placeholders,
            vertex_positions_buffer: self.integrator.vertex_positions_buffer(),
            vertex_attributes_buffer: self.integrator.vertex_attributes_buffer(),
            index_buffer: self.integrator.index_buffer(),
        }
    }

    #[inline(always)]
    pub(crate) fn flush(&self) {
        let ready_delayed_assets = self.integrator.flush(&self.shader_manager);
        for asset in ready_delayed_assets {
            self.add_final_asset_with_handle(asset);
        }
    }

    #[inline(always)]
    pub(crate) fn bump_frame(&self, context: &GraphicsContext) {
        self.integrator.bump_frame(context);
    }

    #[inline(always)]
    pub fn vertex_positions_buffers(&self) -> &Arc<BufferSlice> {
        self.integrator.vertex_positions_buffer()
    }

    #[inline(always)]
    pub fn vertex_attribute_buffers(&self) -> &Arc<BufferSlice> {
        self.integrator.vertex_attributes_buffer()
    }

    #[inline(always)]
    pub(crate) fn index_buffer(&self) -> &Arc<BufferSlice> {
        self.integrator.index_buffer()
    }

    #[inline(always)]
    pub fn asset_manager(&self) -> &Arc<AssetManager> {
        &self.asset_manager
    }

    pub(crate) fn receive_assets(&self) {
        let mut asset_opt = self
            .asset_manager
            .receive_asset_data(AssetTypeGroup::Rendering);
        while let Some(LoadedAssetData {
            handle,
            data,
            priority,
        }) = asset_opt
        {
            self.integrate_with_handle(handle, data, priority);
            asset_opt = self
                .asset_manager
                .receive_asset_data(AssetTypeGroup::Rendering);
        }

        self.flush();
    }

    pub(crate) fn remove_asset(&self, handle: AssetHandle) {
        {
            let mut assets = self.assets.write();
            match handle.asset_type() {
                AssetType::Texture => {
                    assets.textures.remove(&handle.into());
                }
                AssetType::Model => {
                    assets.models.remove(&handle.into());
                }
                AssetType::Mesh => {
                    assets.meshes.remove(&handle.into());
                }
                AssetType::Material => {
                    assets.materials.remove(&handle.into());
                }
                AssetType::Shader => {
                    assets.shaders.remove(&handle.into());
                }
                AssetType::GraphicsPipeline => {
                    assets.graphics_pipelines.remove(&handle.into());
                }
                AssetType::MeshGraphicsPipeline => {
                    assets.mesh_graphics_pipelines.remove(&handle.into());
                }
                AssetType::ComputePipeline => {
                    assets.compute_pipelines.remove(&handle.into());
                }
                AssetType::RayTracingPipeline => {
                    assets.ray_tracing_pipelines.remove(&handle.into());
                }
                _ => {
                    panic!("Not a renderer asset")
                }
            }
        }
        self.asset_manager.notify_unloaded(handle);
    }
}

struct RendererAssetMaps {
    textures: HashMap<TextureHandle, RendererTexture>,
    materials: HashMap<MaterialHandle, RendererMaterial>,
    meshes: HashMap<MeshHandle, RendererMesh>,
    models: HashMap<ModelHandle, RendererModel>,
    shaders: HashMap<ShaderHandle, RendererShader>,
    graphics_pipelines: HashMap<GraphicsPipelineHandle, RendererGraphicsPipeline>,
    mesh_graphics_pipelines: HashMap<MeshGraphicsPipelineHandle, RendererMeshGraphicsPipeline>,
    compute_pipelines: HashMap<ComputePipelineHandle, RendererComputePipeline>,
    ray_tracing_pipelines: HashMap<RayTracingPipelineHandle, RendererRayTracingPipeline>,
}

impl RendererAssetMaps {
    #[allow(unused)]
    #[inline(always)]
    fn is_empty(&self) -> bool {
        self.textures.is_empty()
            && self.materials.is_empty()
            && self.models.is_empty()
            && self.meshes.is_empty()
            && self.shaders.is_empty()
    }
}

pub struct RendererAssetsReadOnly<'a> {
    asset_manager: &'a Arc<AssetManager>,
    maps: RwLockReadGuard<'a, RendererAssetMaps>,
    placeholders: &'a AssetPlaceholders,
    vertex_positions_buffer: &'a Arc<BufferSlice>,
    vertex_attributes_buffer: &'a Arc<BufferSlice>,
    index_buffer: &'a Arc<BufferSlice>,
}

impl RendererAssetsReadOnly<'_> {
    pub fn get_path(&self, handle: AssetHandle) -> Option<String> {
        self.asset_manager.get_asset_path(handle)
    }

    #[inline(always)]
    pub fn get_model(&self, handle: ModelHandle) -> Option<&RendererModel> {
        self.maps.models.get(&handle)
    }

    #[inline(always)]
    pub fn get_mesh(&self, handle: MeshHandle) -> Option<&RendererMesh> {
        self.maps.meshes.get(&handle)
    }

    #[inline(always)]
    pub fn get_material(&self, handle: MaterialHandle) -> &RendererMaterial {
        self.maps
            .materials
            .get(&handle)
            .unwrap_or(self.placeholders.material())
    }

    #[inline(always)]
    pub fn get_material_opt(&self, handle: MaterialHandle) -> Option<&RendererMaterial> {
        self.maps
            .materials
            .get(&handle)
    }

    #[inline(always)]
    pub fn get_placeholder_material(&self) -> &RendererMaterial {
        self.placeholders.material()
    }

    // TODO Support custom views
    #[inline(always)]
    pub fn get_texture(&self, handle: TextureHandle) -> &RendererTexture {
        self.maps
            .textures
            .get(&handle)
            .unwrap_or(self.placeholders.texture_white())
    }

    #[inline(always)]
    pub fn get_texture_opt(&self, handle: TextureHandle) -> Option<&RendererTexture> {
        self.maps.textures.get(&handle)
    }

    #[inline(always)]
    pub fn get_placeholder_texture_black(&self) -> &RendererTexture {
        self.placeholders.texture_black()
    }

    #[inline(always)]
    pub fn get_placeholder_texture_white(&self) -> &RendererTexture {
        self.placeholders.texture_white()
    }

    #[inline(always)]
    pub fn get_shader(&self, handle: ShaderHandle) -> Option<&RendererShader> {
        self.maps.shaders.get(&handle)
    }

    #[inline(always)]
    pub fn has_pipeline(
        &self,
        handle: AssetHandle,
    ) -> bool {
        match handle.asset_type() {
            AssetType::GraphicsPipeline => {
                self.get_graphics_pipeline(handle.into()).is_some()
            }
            AssetType::MeshGraphicsPipeline => {
                self.get_mesh_graphics_pipeline(handle.into()).is_some()
            }
            AssetType::ComputePipeline => {
                self.get_compute_pipeline(handle.into()).is_some()
            }
            AssetType::RayTracingPipeline => {
                self.get_ray_tracing_pipeline(handle.into()).is_some()
            }
            _ => panic!("Asset handle is not a pipeline")
        }
    }

    #[inline(always)]
    pub fn get_graphics_pipeline(
        &self,
        handle: GraphicsPipelineHandle,
    ) -> Option<&Arc<GraphicsPipeline>> {
        self.maps
            .graphics_pipelines
            .get(&handle)
            .map(|c| &c.pipeline)
    }

    #[inline(always)]
    pub fn get_mesh_graphics_pipeline(
        &self,
        handle: MeshGraphicsPipelineHandle,
    ) -> Option<&Arc<MeshGraphicsPipeline>> {
        self.maps
            .mesh_graphics_pipelines
            .get(&handle)
            .map(|c| &c.pipeline)
    }

    #[inline(always)]
    pub fn get_compute_pipeline(
        &self,
        handle: ComputePipelineHandle,
    ) -> Option<&Arc<ComputePipeline>> {
        self.maps
            .compute_pipelines
            .get(&handle)
            .map(|c| &c.pipeline)
    }

    #[inline(always)]
    pub fn get_ray_tracing_pipeline(
        &self,
        handle: RayTracingPipelineHandle,
    ) -> Option<&Arc<RayTracingPipeline>> {
        self.maps
            .ray_tracing_pipelines
            .get(&handle)
            .map(|c| &c.pipeline)
    }

    #[inline(always)]
    pub fn all_graphics_pipelines(
        &self,
    ) -> Iter<'_, GraphicsPipelineHandle, RendererGraphicsPipeline> {
        self.maps.graphics_pipelines.iter()
    }

    #[inline(always)]
    pub fn all_mesh_graphics_pipelines(
        &self,
    ) -> Iter<'_, MeshGraphicsPipelineHandle, RendererMeshGraphicsPipeline> {
        self.maps.mesh_graphics_pipelines.iter()
    }

    #[inline(always)]
    pub fn all_compute_pipelines(
        &self,
    ) -> Iter<'_, ComputePipelineHandle, RendererComputePipeline> {
        self.maps.compute_pipelines.iter()
    }

    #[inline(always)]
    pub fn all_ray_tracing_pipelines(
        &self,
    ) -> Iter<'_, RayTracingPipelineHandle, RendererRayTracingPipeline> {
        self.maps.ray_tracing_pipelines.iter()
    }

    pub fn all_pipeline_handles(&self, asset_type: AssetType) -> SmallVec<[AssetHandle; 16]> {
        let mut handles = SmallVec::<[AssetHandle; 16]>::new();
        match asset_type {
            AssetType::GraphicsPipeline => {
                for handle in self.maps.graphics_pipelines.keys() {
                    handles.push((*handle).into());
                }
            }
            AssetType::MeshGraphicsPipeline => {
                for handle in self.maps.compute_pipelines.keys() {
                    handles.push((*handle).into());
                }
            }
            AssetType::ComputePipeline => {
                for handle in self.maps.compute_pipelines.keys() {
                    handles.push((*handle).into());
                }
            }
            AssetType::RayTracingPipeline => {
                for handle in self.maps.ray_tracing_pipelines.keys() {
                    handles.push((*handle).into());
                }
            }
            _ => panic!("Asset type is not a pipeline type"),
        }
        handles
    }

    #[inline(always)]
    pub fn vertex_positions_buffers(&self) -> &Arc<BufferSlice> {
        &self.vertex_positions_buffer
    }

    #[inline(always)]
    pub fn vertex_attribute_buffers(&self) -> &Arc<BufferSlice> {
        &self.vertex_attributes_buffer
    }

    #[inline(always)]
    pub fn index_buffer(&self) -> &Arc<BufferSlice> {
        self.index_buffer
    }

    #[inline(always)]
    pub fn asset_manager(&self) -> &Arc<AssetManager> {
        self.asset_manager
    }
}
