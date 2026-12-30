use bevy_math::U8Vec4;

use super::*;
use crate::graphics::*;

pub struct AssetPlaceholders {
    texture_white: RendererTexture,
    texture_black: RendererTexture,
    material: RendererMaterial,
}

impl AssetPlaceholders {
    pub fn new(device: &crate::graphics::Device) -> Self {
        let mut zero_data = Vec::<u8>::with_capacity(64 * 64 * 4);
        zero_data.resize(zero_data.capacity(), 255u8);
        let zero_texture = device
            .create_texture(
                &TextureInfo {
                    dimension: TextureDimension::Dim2D,
                    format: Format::RGBA8UNorm,
                    width: 64,
                    height: 64,
                    depth: 1,
                    mip_levels: 1,
                    array_length: 1,
                    samples: SampleCount::Samples1,
                    usage: TextureUsage::SAMPLED
                        | TextureUsage::STORAGE
                        | TextureUsage::INITIAL_COPY,
                    supports_srgb: false,
                },
                Some("AssetZeroTexture"),
            )
            .unwrap();
        device
            .init_texture(&zero_data, &zero_texture, 0, 0)
            .unwrap();
        let zero_view = device.create_texture_view(
            &zero_texture,
            &TextureViewInfo::default(),
            Some("AssetZeroTextureView"),
        );
        let zero_index = if device.supports_bindless() {
            device.insert_texture_into_bindless_heap(&zero_view, TextureLayout::Sampled)
        } else {
            None
        };
        let zero_rtexture = RendererTexture {
            view: zero_view,
            srgb_view: None,
            bindless_index: zero_index,
        };

        zero_data.fill(0u8);
        let zero_texture_black = device
            .create_texture(
                &TextureInfo {
                    dimension: TextureDimension::Dim2D,
                    format: Format::RGBA8UNorm,
                    width: 64,
                    height: 64,
                    depth: 1,
                    mip_levels: 1,
                    array_length: 1,
                    samples: SampleCount::Samples1,
                    usage: TextureUsage::SAMPLED | TextureUsage::COPY_DST,
                    supports_srgb: false,
                },
                Some("AssetZeroTextureBlack"),
            )
            .unwrap();
        device
            .init_texture(&zero_data, &zero_texture_black, 0, 0)
            .unwrap();
        let zero_view_black = device.create_texture_view(
            &zero_texture_black,
            &TextureViewInfo::default(),
            Some("AssetZeroTextureBlackView"),
        );
        let zero_black_index = if device.supports_bindless() {
            device.insert_texture_into_bindless_heap(&zero_view_black, TextureLayout::Sampled)
        } else {
            None
        };
        let zero_rtexture_black = RendererTexture {
            view: zero_view_black,
            srgb_view: None,
            bindless_index: zero_black_index,
        };
        let placeholder_material = RendererMaterial::GltfPbr {
            albedo_texture: None,
            occlusion_roughness_metalness_texture: None,
            albedo_color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
            roughness_factor: 1.0,
            metalness_factor: 0.001,
        };

        Self {
            texture_black: zero_rtexture_black,
            texture_white: zero_rtexture,
            material: placeholder_material,
        }
    }

    #[inline(always)]
    pub fn texture_black(&self) -> &RendererTexture {
        &self.texture_black
    }

    #[inline(always)]
    pub fn texture_white(&self) -> &RendererTexture {
        &self.texture_white
    }

    #[inline(always)]
    pub fn material(&self) -> &RendererMaterial {
        &self.material
    }
}
