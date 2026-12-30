use bevy_math::U8Vec4;
use bytemuck::BoxBytes;
use smallvec::SmallVec;
use sourcerenderer_core::Vec4;

use super::AssetType;
use super::loaded_level::LevelData;
use crate::graphics::{PackedShader, TextureInfo};
use crate::math::BoundingBox;
use crate::renderer::MeshAttributeFlags;

#[derive(Clone)]
pub struct MeshRange {
    pub start: u32,
    pub count: u32,
}

pub struct TextureData {
    pub info: TextureInfo,
    pub data: SmallVec<[BoxBytes; 4]>,
}

pub struct MeshData {
    pub indices: BoxBytes,
    pub vertex_positions: BoxBytes,
    pub vertex_attributes: BoxBytes,
    pub attribute_flags: MeshAttributeFlags,
    pub parts: Box<[MeshRange]>,
    pub bounding_box: Option<BoundingBox>,
    pub vertex_count: u32,
}

#[derive(Clone)]
pub struct ModelData {
    pub mesh_path: String,
    pub material_paths: Vec<String>,
}

#[derive(Clone)]
pub enum MaterialData {
    GltfPbr {
        albedo_texture_path: Option<String>,
        occlusion_roughness_metalness_texture_path: Option<String>,
        albedo_color: U8Vec4,
        roughness_factor: f32,
        metalness_factor: f32,
    },
    VolumePbr {
        albedo_texture_path: String,
        roughness_texture_path: String,
        metalness_texture_path: String,
    }
}

#[derive(Clone)]
pub enum MaterialValue {
    Texture(String),
    Float(f32),
    Vec4(Vec4),
}

pub type ShaderData = PackedShader;

pub type SoundData = ();

pub enum AssetData {
    Texture(TextureData),
    Mesh(MeshData),
    Model(ModelData),
    Sound(SoundData),
    Material(MaterialData),
    Shader(ShaderData),
    Level(LevelData),
}

impl AssetData {
    pub fn asset_type(&self) -> AssetType {
        match self {
            AssetData::Texture(_) => AssetType::Texture,
            AssetData::Mesh(_) => AssetType::Mesh,
            AssetData::Model(_) => AssetType::Model,
            AssetData::Sound(_) => AssetType::Sound,
            AssetData::Material(_) => AssetType::Material,
            AssetData::Shader(_) => AssetType::Shader,
            AssetData::Level(_) => AssetType::Level,
        }
    }
}
