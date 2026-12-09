use std::sync::Arc;
use super::*;
use crate::Mutex;
use crate::asset::{
    AssetData, AssetHandle, AssetLoadPriority, AssetManager, AssetType, MaterialData,
    MaterialHandle, MeshData, ModelData, ShaderData, ShaderHandle, TextureData,
    TextureHandle,
};
use crate::graphics::*;
use log::trace;
use smallvec::SmallVec;
use sourcerenderer_core::gpu::{TexturePlane, TextureSwizzle};

struct DelayedAsset {
    fence: QueueFenceValue,
    asset: RendererAssetWithHandle,
}

pub struct AssetIntegrator {
    device: Arc<crate::graphics::Device>,
    asset_queue: Mutex<Vec<DelayedAsset>>,
    vertex_buffer: AssetBuffer,
    index_buffer: AssetBuffer,
}

impl AssetIntegrator {
    pub(crate) fn new(device: &Arc<crate::graphics::Device>) -> Self {
        let vertex_buffer = AssetBuffer::new(
            device,
            if cfg!(not(target_arch = "wasm32")) {
                AssetBuffer::SIZE_BIG
            } else {
                64
            },
            BufferUsage::VERTEX | BufferUsage::COPY_DST | BufferUsage::STORAGE,
        );
        let index_buffer = AssetBuffer::new(
            device,
            if cfg!(not(target_arch = "wasm32")) {
                AssetBuffer::SIZE_SMALL
            } else {
                64
            },
            BufferUsage::INDEX | BufferUsage::COPY_DST | BufferUsage::STORAGE,
        );

        device.submit_transfers();

        Self {
            device: device.clone(),
            asset_queue: Mutex::new(Vec::new()),
            vertex_buffer,
            index_buffer,
        }
    }

    pub fn integrate<T: Into<AssetHandle>>(
        &self,
        assets: &RendererAssetsReadOnly,
        shader_manager: &ShaderManager,
        handle: T,
        asset_data: AssetData,
        priority: AssetLoadPriority,
    ) -> Option<RendererAssetWithHandle> {
        let handle: AssetHandle = handle.into();
        let path = assets.get_path(handle);
        trace!(
            "Integrating asset: {:?} {:?} {:?}",
            path,
            asset_data.asset_type(),
            handle
        );
        match asset_data {
            AssetData::Texture(texture_data) => {
                let (renderer_texture, fence) =
                    self.integrate_texture(handle.into(), path.as_ref().map(|n| n.as_str()), priority, texture_data);
                let renderer_texture_with_handle =
                    RendererAssetWithHandle::Texture(handle.into(), renderer_texture);

                if let Some(fence) = fence {
                    let mut queue: crate::MutexGuard<'_, Vec<DelayedAsset>> =
                        self.asset_queue.lock().unwrap();
                    queue.push(DelayedAsset {
                        fence,
                        asset: renderer_texture_with_handle,
                    });
                    None
                } else {
                    Some(renderer_texture_with_handle)
                }
            }
            AssetData::Mesh(mesh_data) => Some(RendererAssetWithHandle::Mesh(
                handle.into(),
                self.integrate_mesh(mesh_data),
            )),
            AssetData::Model(model_data) => Some(RendererAssetWithHandle::Model(
                handle.into(),
                self.integrate_model(assets.asset_manager(), model_data),
            )),
            AssetData::Material(material_data) => Some(RendererAssetWithHandle::Material(
                handle.into(),
                self.integrate_material(assets.asset_manager(), material_data),
            )),
            AssetData::Shader(shader_data) => Some(RendererAssetWithHandle::Shader(
                handle.into(),
                self.integrate_shader(assets, shader_manager, handle.into(), shader_data),
            )),
            _ => panic!("Asset type is not a renderer asset"),
        }
    }

    fn integrate_texture(
        &self,
        handle: TextureHandle,
        name: Option<&str>,
        priority: AssetLoadPriority,
        texture_data: TextureData,
    ) -> (RendererTexture, Option<QueueFenceValue>) {
        let name = name.map_or_else(|| format!("{:?}", handle), |n| n.to_string());

        let (texture, fence) =
            self.upload_texture(handle, Some(&name), texture_data, priority == AssetLoadPriority::Low);

        let view = self.device.create_texture_view(
            &texture,
            &TextureViewInfo {
                base_mip_level: 0,
                mip_level_length: texture.info().mip_levels,
                base_array_layer: 0,
                array_layer_length: 1,
                format: None,
                plane: TexturePlane::Primary,
                swizzle: TextureSwizzle::default(),
            },
            Some(&name),
        );
        let srgb_view = if texture.info().supports_srgb {
            let srgb_format = texture.info().format.to_srgb();
            if let Some(srgb_format) = srgb_format {
                let srgb_name = format!("{}_srgb", &name);
                Some(self.device.create_texture_view(
                    &texture,
                    &TextureViewInfo {
                        base_mip_level: 0,
                        mip_level_length: texture.info().mip_levels,
                        base_array_layer: 0,
                        array_layer_length: 1,
                        format: Some(srgb_format),
                        plane: TexturePlane::Primary,
                        swizzle: TextureSwizzle::default(),
                    },
                    Some(&srgb_name),
                ))
            } else {
                log::warn!("SRGB compatibility enabled but format {:?} doesn't have an SRGB equivalent", texture.info().format);
                None
            }
        } else {
            None
        };

        let bindless_index = if self.device.supports_bindless() {
            self.device.insert_texture_into_bindless_heap(&view, if self.device.cares_about_texture_layout() { TextureLayout::Sampled } else { TextureLayout::General })
        } else {
            None
        };
        let renderer_texture = RendererTexture {
            view: view.clone(),
            srgb_view,
            bindless_index,
        };
        (renderer_texture, fence)
    }

    fn integrate_mesh(&self, mesh: MeshData) -> RendererMesh {
        if cfg!(target_arch = "wasm32") {
            // WebGPU can't do multi draw indirect or bindless anyway and likely prefers having single buffer objects per mesh.

            let mut buffer_usage = BufferUsage::VERTEX | BufferUsage::INITIAL_COPY;
            let mut buffer_size = align_up(
                std::mem::size_of_val(&mesh.vertices[..]),
                std::mem::size_of::<crate::asset::Vertex>(),
            );
            if let Some(indices) = mesh.indices.as_ref() {
                buffer_size += align_up(
                    std::mem::size_of_val(&indices[..]),
                    std::mem::size_of::<u32>(),
                );
                buffer_usage |= BufferUsage::INDEX;
            };
            let buffer = AssetBuffer::new(&self.device, buffer_size as u32, buffer_usage);
            let vertex_buffer = buffer.get_slice(
                std::mem::size_of_val(&mesh.vertices[..]),
                std::mem::size_of::<crate::asset::Vertex>(),
            );
            self.device
                .init_buffer(
                    &mesh.vertices[..],
                    vertex_buffer.buffer(),
                    vertex_buffer.offset() as u64,
                )
                .unwrap();

            let index_buffer = mesh.indices.as_ref().map(|indices| {
                let ib_slice = buffer.get_slice(
                    std::mem::size_of_val(&indices[..]),
                    std::mem::size_of::<u32>(),
                );
                self.device
                    .init_buffer(&indices, ib_slice.buffer(), ib_slice.offset() as u64)
                    .unwrap();
                ib_slice
            });
            return RendererMesh {
                vertices: vertex_buffer,
                indices: index_buffer,
                parts: mesh.parts.iter().cloned().collect(), // TODO: change base type to boxed slice
                bounding_box: mesh.bounding_box.clone(),
                vertex_count: mesh.vertex_count,
            };
        }

        assert_ne!(mesh.vertex_count, 0);

        let vertex_buffer = self.vertex_buffer.get_slice(
            std::mem::size_of_val(&mesh.vertices[..]),
            std::mem::size_of::<crate::asset::Vertex>(),
        ); // FIXME: hardcoded vertex size
        self.device
            .init_buffer(
                &mesh.vertices[..],
                vertex_buffer.buffer(),
                vertex_buffer.offset() as u64,
            )
            .unwrap();

        let index_buffer = mesh.indices.as_ref().map(|indices| {
            let buffer = self.index_buffer.get_slice(
                std::mem::size_of_val(&indices[..]),
                std::mem::size_of::<u32>(),
            );
            self.device
                .init_buffer(&indices, buffer.buffer(), buffer.offset() as u64)
                .unwrap();
            buffer
        });

        RendererMesh {
            vertices: vertex_buffer,
            indices: index_buffer,
            parts: mesh.parts.iter().cloned().collect(), // TODO: change base type to boxed slice
            bounding_box: mesh.bounding_box.clone(),
            vertex_count: mesh.vertex_count,
        }
    }

    fn upload_texture(
        &self,
        handle: TextureHandle,
        name: Option<&str>,
        texture_data: TextureData,
        do_async: bool,
    ) -> (Arc<Texture>, Option<QueueFenceValue>) {
        let name = name.map_or_else(|| format!("{:?}", handle), |n| n.to_string());
        let texture = self
            .device
            .create_texture(&texture_data.info, Some(&name))
            .unwrap();
        let subresources = texture_data.info.array_length * texture_data.info.mip_levels;
        let mut fence = Option::<QueueFenceValue>::None;
        for subresource in 0..subresources {
            let mip_level = subresource % texture_data.info.mip_levels;
            let array_index = subresource / texture_data.info.mip_levels;
            if do_async {
                fence = self
                    .device
                    .init_texture_async(
                        &texture_data.data[subresource as usize][..],
                        &texture,
                        mip_level,
                        array_index,
                    )
                    .unwrap();
            } else {
                self.device
                    .init_texture(
                        &texture_data.data[subresource as usize][..],
                        &texture,
                        mip_level,
                        array_index,
                    )
                    .unwrap();
            }
        }
        (texture, fence)
    }

    fn integrate_material(
        &self,
        asset_manager: &Arc<AssetManager>,
        material: MaterialData,
    ) -> RendererMaterial {
        match material {
            MaterialData::SimplePBR {
                albedo_path, roughness_path, metalness_path, albedo_color, roughness_factor, metalness_factor
            } => {
                RendererMaterial::SimplePBR {
                    albedo: albedo_path.map(|path| asset_manager.get_or_reserve_handle(&path, AssetType::Texture).into()),
                    roughness: roughness_path.map(|path| asset_manager.get_or_reserve_handle(&path, AssetType::Texture).into()),
                    metalness: metalness_path.map(|path| asset_manager.get_or_reserve_handle(&path, AssetType::Texture).into()),
                    albedo_color,
                    roughness_factor,
                    metalness_factor,
                }
            }
        }
    }

    fn integrate_model(
        &self,
        asset_manager: &Arc<AssetManager>,
        model: ModelData,
    ) -> RendererModel {
        let mesh_handle = asset_manager.get_or_reserve_handle(&model.mesh_path, AssetType::Mesh);

        let mut renderer_materials =
            SmallVec::<[MaterialHandle; 16]>::with_capacity(model.material_paths.len());
        for material_path in &model.material_paths {
            let material_handle =
                asset_manager.get_or_reserve_handle(material_path, AssetType::Material);
            renderer_materials.push(material_handle.into());
        }

        RendererModel::new(mesh_handle.into(), renderer_materials)
    }

    fn integrate_shader(
        &self,
        assets: &RendererAssetsReadOnly,
        shader_manager: &ShaderManager,
        handle: ShaderHandle,
        shader: ShaderData,
    ) -> RendererShader {
        let str: String;
        if let Some(path) = assets.get_path(handle.into()) {
            let shader_built_dir = env!("SHADERS_BUILT_DIR");
            let shaders_idx = path.find(shader_built_dir);
            if let Some(mut shaders_idx) = shaders_idx {
                shaders_idx += shader_built_dir.len() + 1;
                str = (&path[shaders_idx..]).to_string();
            } else {
                str = path;
            }
        } else {
            let asset_handle: AssetHandle = handle.into();
            str = format!("Shader {}", asset_handle.index());
        }

        let shader = Arc::new(self.device.create_shader(&shader, Some(&str)));
        shader_manager.queue_pipelines_containing_shader(assets, handle, &shader);
        shader
    }

    pub(super) fn flush(
        &self,
        shader_manager: &ShaderManager,
    ) -> SmallVec<[RendererAssetWithHandle; 2]> {
        let mut retained_delayed_assets = SmallVec::<[DelayedAsset; 2]>::new();
        let mut ready_delayed_assets = SmallVec::<[RendererAssetWithHandle; 2]>::new();
        {
            let mut queue = self.asset_queue.lock().unwrap();
            for delayed_asset in queue.drain(..) {
                if self.device.completed_queue_counter(delayed_asset.fence.0)
                    >= delayed_asset.fence.1
                {
                    ready_delayed_assets.push(delayed_asset.asset);
                } else {
                    retained_delayed_assets.push(delayed_asset);
                }
            }
            queue.extend(retained_delayed_assets);
        }

        let finished_pipelines = shader_manager.pull_finished_pipelines();
        for asset in finished_pipelines {
            ready_delayed_assets.push(asset);
        }

        // Make sure the work initializing the resources actually gets submitted
        self.device.submit_transfers();
        self.device.free_completed_transfers();

        ready_delayed_assets
    }

    #[inline(always)]
    pub(crate) fn bump_frame(&self, context: &GraphicsContext) {
        self.vertex_buffer.bump_frame(context);
        self.index_buffer.bump_frame(context);
    }

    #[inline(always)]
    pub(crate) fn vertex_buffer(&self) -> &Arc<BufferSlice> {
        self.vertex_buffer.buffer()
    }

    #[inline(always)]
    pub(crate) fn index_buffer(&self) -> &Arc<BufferSlice> {
        self.index_buffer.buffer()
    }
}
