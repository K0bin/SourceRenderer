use std::any::TypeId;
use std::sync::Arc;
use bevy_math::{IVec2, IVec4, U8Vec4, UVec2, UVec4, Vec3A};
use bitflags::bitflags;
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
use sourcerenderer_core::{HalfVec2, HalfVec3, HalfVec3A, Vec2, Vec3, Vec4};

struct DelayedAsset {
    fence: QueueFenceValue,
    asset: RendererAssetWithHandle,
}

bitflags! {
  #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
  pub struct MeshAttributeFlags : u16 {
    const NORMAL      = 0b1;
    const UV          = 0b10;
    const COLOR       = 0b100;
    const TANGENTS    = 0b1000;
    const LIGHTMAP_UV = 0b10000;  // Lightmap
    const UV2         = 0b100000; // Material blending => Vec3 (z is blending factor)
    const OTHER1F32   = 0b1000000;
    const OTHER2F32   = 0b10000000;
    const OTHER4F32   = 0b100000000;
    const OTHER1U32   = 0b1000000000;
    const OTHER2U32   = 0b10000000000;
    const OTHER4U32   = 0b100000000000;
    const OTHER1I32   = 0b1000000000000;
    const OTHER2I32   = 0b10000000000000;
    const OTHER4I32   = 0b100000000000000;
  }
}

// TODO: Pack normals, pick better formats, etc

fn std430_align<T : 'static>() -> usize {
    if TypeId::of::<T>() == TypeId::of::<Vec3>() {
        return std::mem::size_of::<Vec3A>().max(std::mem::align_of::<Vec3A>())
    }
    if TypeId::of::<T>() == TypeId::of::<HalfVec3>() {
        return std::mem::size_of::<HalfVec3>().max(std::mem::align_of::<HalfVec3A>())
    }

    // Make sure vec2 gets aligned to 8
    std::mem::size_of::<T>().max(std::mem::align_of::<T>())
}

impl MeshAttributeFlags {
    pub fn stride(self) -> usize {
        let mut stride = 0usize;
        if self.contains(MeshAttributeFlags::NORMAL) {
            stride = align_up(stride, std430_align::<Vec3>());
            stride += std::mem::size_of::<Vec3>();
        }
        if self.contains(MeshAttributeFlags::UV) {
            let test = std430_align::<HalfVec2>();
            stride = align_up(stride, std430_align::<HalfVec2>());
            stride += std::mem::size_of::<HalfVec2>();
        }
        if self.contains(MeshAttributeFlags::TANGENTS) {
            stride = align_up(stride, std430_align::<Vec2>());
            stride += std::mem::size_of::<Vec2>();
        }
        if self.contains(MeshAttributeFlags::LIGHTMAP_UV) {
            stride = align_up(stride, std430_align::<HalfVec2>());
            stride += std::mem::size_of::<HalfVec2>();
        }
        if self.contains(MeshAttributeFlags::UV2) {
            stride = align_up(stride, std430_align::<HalfVec3>());
            stride += std::mem::size_of::<HalfVec3>();
        }
        if self.contains(MeshAttributeFlags::COLOR) {
            stride = align_up(stride, std430_align::<U8Vec4>());
            stride += std::mem::size_of::<U8Vec4>();
        }

        if self.contains(MeshAttributeFlags::OTHER4F32) {
            stride = align_up(stride, std430_align::<Vec4>());
            stride += std::mem::size_of::<Vec4>();
        }
        if self.contains(MeshAttributeFlags::OTHER4U32) {
            stride = align_up(stride, std430_align::<UVec4>());
            stride += std::mem::size_of::<UVec4>();
        }
        if self.contains(MeshAttributeFlags::OTHER4I32) {
            stride = align_up(stride, std430_align::<IVec4>());
            stride += std::mem::size_of::<UVec4>();
        }

        if self.contains(MeshAttributeFlags::OTHER2F32) {
            stride = align_up(stride, std430_align::<Vec2>());
            stride += std::mem::size_of::<Vec2>();
        }
        if self.contains(MeshAttributeFlags::OTHER2U32) {
            stride = align_up(stride, std430_align::<UVec2>());
            stride += std::mem::size_of::<UVec2>();
        }
        if self.contains(MeshAttributeFlags::OTHER2I32) {
            stride = align_up(stride, std430_align::<IVec2>());
            stride += std::mem::size_of::<IVec2>();
        }

        if self.contains(MeshAttributeFlags::OTHER1F32) {
            stride = align_up(stride, std430_align::<f32>());
            stride += std::mem::size_of::<f32>();
        }
        if self.contains(MeshAttributeFlags::OTHER1U32) {
            stride = align_up(stride, std430_align::<u32>());
            stride += std::mem::size_of::<u32>();
        }
        if self.contains(MeshAttributeFlags::OTHER1I32) {
            stride = align_up(stride, std430_align::<i32>());
            stride += std::mem::size_of::<i32>();
        }

        align_up(stride, std430_align::<Vec4>())
    }

    pub fn offset(self, attribute: MeshAttributeFlags) -> usize {
        assert!(self.contains(attribute));
        assert_eq!(attribute.bits().count_ones(), 1);

        let mut offset = 0usize;
        if self.contains(MeshAttributeFlags::NORMAL) {
            offset = align_up(offset, std430_align::<Vec3>());
            if attribute == MeshAttributeFlags::NORMAL {
                return offset;
            }
            offset += std::mem::size_of::<Vec3>();
        }
        if self.contains(MeshAttributeFlags::UV) {
            offset = align_up(offset, std430_align::<HalfVec2>());
            if attribute == MeshAttributeFlags::UV {
                return offset;
            }
            offset += std::mem::size_of::<HalfVec2>();
        }
        if self.contains(MeshAttributeFlags::TANGENTS) {
            offset = align_up(offset, std430_align::<Vec2>());
            if attribute == MeshAttributeFlags::TANGENTS {
                return offset;
            }
            offset += std::mem::size_of::<Vec2>();
        }
        if self.contains(MeshAttributeFlags::LIGHTMAP_UV) {
            offset = align_up(offset, std430_align::<HalfVec2>());
            if attribute == MeshAttributeFlags::LIGHTMAP_UV {
                return offset;
            }
            offset += std::mem::size_of::<HalfVec2>();
        }
        if self.contains(MeshAttributeFlags::UV2) {
            offset = align_up(offset, std430_align::<HalfVec3>());
            if attribute == MeshAttributeFlags::UV2 {
                return offset;
            }
            offset += std::mem::size_of::<HalfVec3>();
        }
        if self.contains(MeshAttributeFlags::COLOR) {
            offset = align_up(offset, std430_align::<U8Vec4>());
            if attribute == MeshAttributeFlags::COLOR {
                return offset;
            }
            offset += std::mem::size_of::<U8Vec4>();
        }

        if self.contains(MeshAttributeFlags::OTHER4F32) {
            offset = align_up(offset, std430_align::<Vec4>());
            if attribute == MeshAttributeFlags::OTHER4F32 {
                return offset;
            }
            offset += std::mem::size_of::<Vec4>();
        }
        if self.contains(MeshAttributeFlags::OTHER4U32) {
            offset = align_up(offset, std430_align::<UVec4>());
            if attribute == MeshAttributeFlags::OTHER4U32 {
                return offset;
            }
            offset += std::mem::size_of::<UVec4>();
        }
        if self.contains(MeshAttributeFlags::OTHER4I32) {
            offset = align_up(offset, std430_align::<IVec4>());
            if attribute == MeshAttributeFlags::OTHER4I32 {
                return offset;
            }
            offset += std::mem::size_of::<IVec4>();
        }

        if self.contains(MeshAttributeFlags::OTHER2F32) {
            offset = align_up(offset, std430_align::<Vec2>());
            if attribute == MeshAttributeFlags::OTHER2F32 {
                return offset;
            }
            offset += std::mem::size_of::<Vec2>();
        }
        if self.contains(MeshAttributeFlags::OTHER2U32) {
            offset = align_up(offset, std430_align::<UVec2>());
            if attribute == MeshAttributeFlags::OTHER2U32 {
                return offset;
            }
            offset += std::mem::size_of::<UVec2>();
        }
        if self.contains(MeshAttributeFlags::OTHER2I32) {
            offset = align_up(offset, std430_align::<IVec2>());
            if attribute == MeshAttributeFlags::OTHER2I32 {
                return offset;
            }
            offset += std::mem::size_of::<Vec2>();
        }

        if self.contains(MeshAttributeFlags::OTHER1F32) {
            offset = align_up(offset, std430_align::<f32>());
            if attribute == MeshAttributeFlags::OTHER1F32 {
                return offset;
            }
            offset += std::mem::size_of::<f32>();
        }
        if self.contains(MeshAttributeFlags::OTHER1U32) {
            offset = align_up(offset, std430_align::<u32>());
            if attribute == MeshAttributeFlags::OTHER1U32 {
                return offset;
            }
            offset += std::mem::size_of::<u32>();
        }
        if self.contains(MeshAttributeFlags::OTHER1I32) {
            offset = align_up(offset, std430_align::<i32>());
            if attribute == MeshAttributeFlags::OTHER1I32 {
                return offset;
            }
            offset += std::mem::size_of::<i32>();
        }

        offset
    }
    pub fn alignment(self) -> usize {
        let mut alignment = 0usize;
        if self.contains(MeshAttributeFlags::NORMAL) {
            alignment = alignment.max(std430_align::<Vec3>());
        }
        if self.contains(MeshAttributeFlags::UV) {
            alignment = alignment.max(std430_align::<HalfVec2>());
        }
        if self.contains(MeshAttributeFlags::COLOR) {
            alignment = alignment.max(std430_align::<U8Vec4>());
        }
        if self.contains(MeshAttributeFlags::TANGENTS) {
            alignment = alignment.max(std430_align::<Vec2>());
        }
        if self.contains(MeshAttributeFlags::LIGHTMAP_UV) {
            alignment = alignment.max(std430_align::<HalfVec3>());
        }
        if self.contains(MeshAttributeFlags::UV2) {
            alignment = alignment.max(std430_align::<HalfVec2>());
        }

        if self.contains(MeshAttributeFlags::OTHER4F32) {
            alignment = alignment.max(std430_align::<Vec4>());
        }
        if self.contains(MeshAttributeFlags::OTHER4U32) {
            alignment = alignment.max(std430_align::<UVec4>());
        }
        if self.contains(MeshAttributeFlags::OTHER4I32) {
            alignment = alignment.max(std430_align::<IVec4>());
        }

        if self.contains(MeshAttributeFlags::OTHER2F32) {
            alignment = alignment.max(std430_align::<Vec2>());
        }
        if self.contains(MeshAttributeFlags::OTHER2U32) {
            alignment = alignment.max(std430_align::<UVec2>());
        }
        if self.contains(MeshAttributeFlags::OTHER2I32) {
            alignment = alignment.max(std430_align::<IVec2>());
        }

        if self.contains(MeshAttributeFlags::OTHER1F32) {
            alignment = alignment.max(std430_align::<f32>());
        }
        if self.contains(MeshAttributeFlags::OTHER1U32) {
            alignment = alignment.max(std430_align::<u32>());
        }
        if self.contains(MeshAttributeFlags::OTHER1I32) {
            alignment = alignment.max(std430_align::<i32>());
        }

        alignment
    }
}

pub struct AssetIntegrator {
    device: Arc<crate::graphics::Device>,
    asset_queue: Mutex<Vec<DelayedAsset>>,
    vertex_positions_buffer: AssetBuffer,
    vertex_attributes_buffer: AssetBuffer,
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

        let vertex_buffer_positions = AssetBuffer::new(
            device,
            AssetBuffer::SIZE_BIG,
            BufferUsage::VERTEX | BufferUsage::COPY_DST | BufferUsage::STORAGE,
        );
        let vertex_buffer_attributes = AssetBuffer::new(
            device,
            AssetBuffer::SIZE_BIG,
            BufferUsage::VERTEX | BufferUsage::COPY_DST | BufferUsage::STORAGE,
        );

        Self {
            device: device.clone(),
            asset_queue: Mutex::new(Vec::new()),
            vertex_positions_buffer: vertex_buffer_positions,
            vertex_attributes_buffer: vertex_buffer_attributes,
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

        let buffer_slice_positions = self.vertex_positions_buffer.get_slice(
            std::mem::size_of_val(&mesh.vertex_positions[..]),
            std::mem::align_of::<Vec3A>(),
        );
        self.device
            .init_buffer(
                &mesh.vertex_positions[..],
                buffer_slice_positions.buffer(),
                buffer_slice_positions.offset() as u64,
            )
            .unwrap();

        let buffer_slice_attributes = self.vertex_attributes_buffer.get_slice(
            std::mem::size_of_val(&mesh.vertex_attributes[..]),
            MeshAttributeFlags::all().stride(),
        );
        self.device
            .init_buffer(
                &mesh.vertex_attributes[..],
                buffer_slice_attributes.buffer(),
                buffer_slice_attributes.offset() as u64,
            )
            .unwrap();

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

        RendererMesh {
            vertex_attributes: buffer_slice_attributes,
            vertex_positions: buffer_slice_positions,
            attribute_flags: mesh.attribute_flags,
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
            MaterialData::GltfPbr {
                albedo_texture_path, occlusion_roughness_metalness_texture_path, albedo_color, roughness_factor, metalness_factor
            } => {
                RendererMaterial::GltfPbr {
                    albedo_texture: albedo_texture_path.map(|path| asset_manager.get_or_reserve_handle(&path, AssetType::Texture).into()),
                    occlusion_roughness_metalness_texture: occlusion_roughness_metalness_texture_path.map(|path| asset_manager.get_or_reserve_handle(&path, AssetType::Texture).into()),
                    albedo_color,
                    roughness_factor,
                    metalness_factor,
                }
            }
            MaterialData::VolumePbr {
                albedo_texture_path, roughness_texture_path, metalness_texture_path
            } => {
                RendererMaterial::VolumePbr {
                    albedo_texture: asset_manager.get_or_reserve_handle(&albedo_texture_path, AssetType::Texture).into(),
                    roughness_texture: asset_manager.get_or_reserve_handle(&roughness_texture_path, AssetType::Texture).into(),
                    metalness_texture: asset_manager.get_or_reserve_handle(&metalness_texture_path, AssetType::Texture).into(),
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
        self.vertex_positions_buffer.bump_frame(context);
        self.vertex_attributes_buffer.bump_frame(context);
        self.index_buffer.bump_frame(context);
    }

    #[inline(always)]
    pub(crate) fn vertex_positions_buffer(&self) -> &Arc<BufferSlice> {
        &self.vertex_positions_buffer.buffer()
    }

    #[inline(always)]
    pub(crate) fn vertex_attributes_buffer(&self) -> &Arc<BufferSlice> {
        &self.vertex_attributes_buffer.buffer()
    }

    #[inline(always)]
    pub(crate) fn index_buffer(&self) -> &Arc<BufferSlice> {
        self.index_buffer.buffer()
    }
}
