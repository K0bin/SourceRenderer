use std::sync::Arc;
use bevy_math::U8Vec4;
use smallvec::SmallVec;
use sourcerenderer_core::Vec4;

use super::*;
use crate::asset::*;
use crate::graphics::{BindlessSlot, Shader, Texture, TextureView};
use crate::math::BoundingBox;

pub struct RendererTexture {
    pub(crate) view: Arc<TextureView>,
    pub(crate) srgb_view: Option<Arc<TextureView>>,
    pub(crate) bindless_index: Option<BindlessSlot>,
}

impl PartialEq for RendererTexture {
    fn eq(&self, other: &Self) -> bool {
        self.view == other.view
    }
}
impl Eq for RendererTexture {}

impl RendererTexture {
    pub(crate) fn texture(&self) -> &Texture {
        self.view.texture().unwrap().as_ref()
    }
}


pub enum RendererMaterial {
    GltfPbr {
        albedo_texture: Option<TextureHandle>,
        occlusion_roughness_metalness_texture: Option<TextureHandle>,
        albedo_color: U8Vec4,
        roughness_factor: f32,
        metalness_factor: f32,
    },
    VolumePbr {
        albedo_texture: TextureHandle,
        roughness_texture: TextureHandle,
        metalness_texture: TextureHandle,
    },
}

impl RendererMaterial {

    pub fn sorting_key(&self) -> u64 {
        #[inline(always)]
        fn get_tex_index(texture: Option<TextureHandle>) -> u64 {
            texture.map(|t| {
                let handle: AssetHandle = t.into();
                handle.index()
            }).unwrap_or(0)
        }

        let mut sort_index = 0u64;
        let enum_index;
        match self {
            RendererMaterial::GltfPbr {
                albedo_texture, occlusion_roughness_metalness_texture,
                ..
            } => {
                enum_index = 0;

                // 6 bits for the texture, packed right to left
                let mut bit_pos = 64;
                const BITS_PER_TEXTURE: u64 = 6;

                bit_pos -= BITS_PER_TEXTURE;
                let albedo_tex_index = get_tex_index(*albedo_texture);
                sort_index |= (albedo_tex_index % ((BITS_PER_TEXTURE << 6) - 1)) << bit_pos;
                bit_pos -= BITS_PER_TEXTURE;
                let occlusion_roughness_metalness_tex_index = get_tex_index(*occlusion_roughness_metalness_texture);
                sort_index |= (occlusion_roughness_metalness_tex_index % ((BITS_PER_TEXTURE << 6) - 1)) << bit_pos;
            },

            RendererMaterial::VolumePbr {
                albedo_texture, roughness_texture, metalness_texture,
                ..
            } => {
                enum_index = 1;

                // 6 bits for the texture, packed right to left
                let mut bit_pos = 64;
                const BITS_PER_TEXTURE: u64 = 6;

                bit_pos -= BITS_PER_TEXTURE;
                let albedo_tex_index = get_tex_index(Some(*albedo_texture));
                sort_index |= (albedo_tex_index % ((BITS_PER_TEXTURE << 6) - 1)) << bit_pos;
                bit_pos -= BITS_PER_TEXTURE;
                let roughness_tex_index = get_tex_index(Some(*roughness_texture));
                sort_index |= (roughness_tex_index % ((BITS_PER_TEXTURE << 6) - 1)) << bit_pos;
                bit_pos -= BITS_PER_TEXTURE;
                let metalness_tex_index = get_tex_index(Some(*metalness_texture));
                sort_index |= (metalness_tex_index % ((BITS_PER_TEXTURE << 6) - 1)) << bit_pos;
            },
        }
        sort_index >>= 4;
        sort_index |= (enum_index % 0b111111) << 58; // 6 bits for enum index
        sort_index
    }
}

pub struct RendererModel {
    mesh: MeshHandle,
    materials: SmallVec<[MaterialHandle; 16]>,
}

impl RendererModel {
    pub fn new(mesh: MeshHandle, materials: SmallVec<[MaterialHandle; 16]>) -> Self {
        Self {
            mesh: mesh,
            materials,
        }
    }

    #[inline(always)]
    pub fn mesh_handle(&self) -> MeshHandle {
        self.mesh
    }

    #[inline(always)]
    pub fn material_handles(&self) -> &[MaterialHandle] {
        &self.materials
    }
}

pub type RendererShader = Arc<Shader>;
pub type RendererGraphicsPipeline = CompiledPipeline<GraphicsCompileTask>;
pub type RendererMeshGraphicsPipeline = CompiledPipeline<MeshGraphicsCompileTask>;
pub type RendererComputePipeline = CompiledPipeline<ComputeCompileTask>;
pub type RendererRayTracingPipeline = CompiledPipeline<RayTracingCompileTask>;

pub struct RendererMesh {
    pub vertex_positions: AssetBufferSlice,
    pub vertex_attributes: AssetBufferSlice,
    pub attribute_flags: MeshAttributeFlags,
    pub indices: Option<AssetBufferSlice>,
    pub parts: Box<[MeshRange]>,
    pub bounding_box: Option<BoundingBox>,
    pub vertex_count: u32,
}

impl RendererMesh {
    pub fn sorting_key(&self) -> u64 {
        self as *const RendererMesh as u64
    }
}
