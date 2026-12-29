use std::sync::Arc;
use atomic_refcell::AtomicRefCell;
use bevy_math::{U8Vec4, Vec3A};
use bitflags::bitflags;
use num_enum::{IntoPrimitive, TryFromPrimitive};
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
use sourcerenderer_core::{Vec2, Vec4};

struct DelayedAsset {
    fence: QueueFenceValue,
    asset: RendererAssetWithHandle,
}

#[repr(C)]
#[derive(Clone, PartialEq, Debug, Default)]
pub struct AllAttributesVertex {
    pub position: Vec3A,
    pub normal: Vec3A,
    pub uv: Vec2,
    pub other_2: Vec2,
    pub other_4: Vec4,
    pub other_1: f32,
    pub color: U8Vec4,
}

const _: () = assert_eq!(std::mem::size_of::<AllAttributesVertex>(), 72);


bitflags! {
  #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
  pub struct MeshAttributeFlags : u16 {
    const POSITION  = 0b1;
    const NORMAL    = 0b11;
    const UV        = 0b111;
    const COLOR     = 0b1111;
    const OTHER1F32 = 0b11111;
    const OTHER2F32 = 0b111111;
    const OTHER4F32 = 0b1111111;
  }
}

#[repr(usize)]
#[derive(Debug, Clone, PartialEq, Eq, Hash, IntoPrimitive, TryFromPrimitive)]
pub enum MeshAttribute {
    Position = 0usize,
    Normal = 1usize,
    UV = 2usize,
    Color = 3usize,
    Other1F32 = 4usize,
    Other2F32 = 5usize,
    Other4F32 = 6usize,
}

impl MeshAttribute {
    pub fn size(self) -> usize {
        if self == MeshAttribute::Position {
            std::mem::size_of::<f32>() * 3
        } else if self == MeshAttribute::Normal {
            std::mem::size_of::<f32>() * 3
        } else if self == MeshAttribute::UV {
            std::mem::size_of::<f32>() * 2
        } else if self == MeshAttribute::Color {
            std::mem::size_of::<u8>() * 4
        } else if self == MeshAttribute::Other1F32 {
            std::mem::size_of::<f32>()
        } else if self == MeshAttribute::Other2F32 {
            std::mem::size_of::<f32>() * 2
        } else if self == MeshAttribute::Other4F32 {
            std::mem::size_of::<u8>() * 4
        } else {
            unreachable!()
        }
    }
}

pub const MESH_ATTRIBUTE_COUNT: usize = 7;
const EMPTY_BUFFER_SIZE: u64 = 6;

pub struct AssetIntegrator {
    device: Arc<crate::graphics::Device>,
    asset_queue: Mutex<Vec<DelayedAsset>>,
    attribute_buffers: [AtomicRefCell<AssetBuffer>; MESH_ATTRIBUTE_COUNT], // TODO: Consider grouping: Positions, Essentials (normals + UV), Color, Other1, Other2, Other4
    index_buffer: AssetBuffer,
}

impl AssetIntegrator {
    pub(crate) fn new(device: &Arc<crate::graphics::Device>) -> Self {
        let index_buffer = AssetBuffer::new(
            device,
            AssetBuffer::SIZE_MEDIUM,
            BufferUsage::INDEX | BufferUsage::COPY_DST | BufferUsage::STORAGE,
        );

        device.submit_transfers();

        let empty_attribute_buffers = [
            AtomicRefCell::new(AssetBuffer::new(
                device,
                AssetBuffer::SIZE_BIG,
                BufferUsage::VERTEX | BufferUsage::COPY_DST | BufferUsage::STORAGE,
            )),
            AtomicRefCell::new(AssetBuffer::new(
                device,
                EMPTY_BUFFER_SIZE,
                BufferUsage::VERTEX | BufferUsage::COPY_DST | BufferUsage::STORAGE,
            )),
            AtomicRefCell::new(AssetBuffer::new(
                device,
                EMPTY_BUFFER_SIZE,
                BufferUsage::VERTEX | BufferUsage::COPY_DST | BufferUsage::STORAGE,
            )),
            AtomicRefCell::new(AssetBuffer::new(
                device,
                EMPTY_BUFFER_SIZE,
                BufferUsage::VERTEX | BufferUsage::COPY_DST | BufferUsage::STORAGE,
            )),
            AtomicRefCell::new(AssetBuffer::new(
                device,
                EMPTY_BUFFER_SIZE,
                BufferUsage::VERTEX | BufferUsage::COPY_DST | BufferUsage::STORAGE,
            )),
            AtomicRefCell::new(AssetBuffer::new(
                device,
                EMPTY_BUFFER_SIZE,
                BufferUsage::VERTEX | BufferUsage::COPY_DST | BufferUsage::STORAGE,
            )),
            AtomicRefCell::new(AssetBuffer::new(
                device,
                EMPTY_BUFFER_SIZE,
                BufferUsage::VERTEX | BufferUsage::COPY_DST | BufferUsage::STORAGE,
            )),
        ];

        Self {
            device: device.clone(),
            asset_queue: Mutex::new(Vec::new()),
            attribute_buffers: empty_attribute_buffers,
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
        assert_ne!(mesh.vertex_count, 0);

        let mut attribute_slices = SmallVec::<[AssetBufferSlice; MESH_ATTRIBUTE_COUNT]>::with_capacity(MESH_ATTRIBUTE_COUNT);
        for (attribute_idx, attribute) in mesh.attributes.iter().enumerate() {
            if attribute.len() == 0 {
                continue;
            }
            let attribute_kind = MeshAttribute::try_from(attribute_idx).unwrap();

            let mut buffer = self.attribute_buffers[attribute_idx].borrow_mut();
            if buffer.buffer_size() == EMPTY_BUFFER_SIZE {
                let new_buffer =  AssetBuffer::new(
                    &self.device,
                    AssetBuffer::SIZE_MEDIUM,
                    BufferUsage::VERTEX | BufferUsage::COPY_DST | BufferUsage::STORAGE,
                );
                *buffer = new_buffer;
            }

            let buffer_slice = buffer.get_slice(
                std::mem::size_of_val(&attribute[..]),
                attribute_kind.size(),
            );
            
            self.device
                .init_buffer(
                    &attribute[..],
                    buffer_slice.buffer(),
                    buffer_slice.offset() as u64,
                )
                .unwrap();

            attribute_slices.insert(attribute_idx, buffer_slice);
        }

        let index_buffer = if mesh.indices.len() != 0 {
            let buffer = self.index_buffer.get_slice(
                std::mem::size_of_val(&mesh.indices[..]),
                std::mem::size_of::<u32>(),
            );
            self.device
                .init_buffer(&mesh.indices, buffer.buffer(), buffer.offset() as u64)
                .unwrap();
            Some(buffer)
        } else {
            None
        };

        let Ok(attributes) = attribute_slices.into_inner() else {
            unreachable!()
        };

        RendererMesh {
            attributes,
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
        for attributes in &self.attribute_buffers {
            let attribute_ref = attributes.borrow();
            attribute_ref.bump_frame(context);
        }
        self.index_buffer.bump_frame(context);
    }

    #[inline(always)]
    pub(crate) fn attribute_buffers(&self) -> [Arc<BufferSlice>; MESH_ATTRIBUTE_COUNT] {
        [
            self.attribute_buffers[0].borrow().buffer().clone(),
            self.attribute_buffers[1].borrow().buffer().clone(),
            self.attribute_buffers[2].borrow().buffer().clone(),
            self.attribute_buffers[3].borrow().buffer().clone(),
            self.attribute_buffers[4].borrow().buffer().clone(),
            self.attribute_buffers[5].borrow().buffer().clone(),
            self.attribute_buffers[6].borrow().buffer().clone(),
        ]
    }

    #[inline(always)]
    pub(crate) fn attribute_buffer(&self, attribute: MeshAttribute) -> Arc<BufferSlice> {
        let attribute = self.attribute_buffers[attribute as usize].borrow();
        attribute.buffer().clone()
    }

    #[inline(always)]
    pub(crate) fn index_buffer(&self) -> &Arc<BufferSlice> {
        self.index_buffer.buffer()
    }
}
