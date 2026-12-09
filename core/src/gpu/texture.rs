use serde::{Deserialize, Serialize};

use super::*;

use bitflags::bitflags;

bitflags! {
  #[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
  pub struct TextureUsage: u32 {
    const SAMPLED       = 0b1;
    const RENDER_TARGET = 0b10;
    const STORAGE       = 0b100;
    const COPY_SRC      = 0b1000;
    const COPY_DST      = 0b10000;
    const RESOLVE_SRC   = 0b100000;
    const RESOLVE_DST   = 0b1000000;
    const BLIT_SRC      = 0b10000000;
    const BLIT_DST      = 0b100000000;
    const DEPTH_STENCIL = 0b1000000000;
    const INITIAL_COPY  = 0b10000000000;

    const GPU_WRITABLE = 0b10 | 0b100 | 0b10000 | 0b1000000 | 0b100000000 | 0b1000000000;
  }
}

impl TextureUsage {
    pub fn gpu_writable(&self) -> bool {
        self.intersects(Self::GPU_WRITABLE)
    }
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
pub enum TextureLayout {
    Undefined,
    General,
    GeneralReadOnly,
    Sampled,
    Present,
    RenderTarget,
    DepthStencilRead,
    DepthStencilReadWrite,
    Storage,
    CopySrc,
    CopyDst,
    ResolveSrc,
    ResolveDst,
}

impl Default for TextureLayout {
    fn default() -> Self {
        Self::Undefined
    }
}

impl TextureLayout {
    pub fn applies_to_sync_stages(self, sync_stage: BarrierSync) -> bool {
        let all_texture_stages =
            BarrierSync::TASK_SHADER
                | BarrierSync::MESH_SHADER
                | BarrierSync::COMPUTE_SHADER
                | BarrierSync::RAY_TRACING_SHADER
                | BarrierSync::VERTEX_SHADER
                | BarrierSync::FRAGMENT_SHADER
                | BarrierSync::COPY
                | BarrierSync::RESOLVE
                | BarrierSync::BLIT
                | BarrierSync::CLEAR
                | BarrierSync::EARLY_DEPTH
                | BarrierSync::LATE_DEPTH
                | BarrierSync::RENDER_TARGET;

        let stages =  match self {
            TextureLayout::CopyDst | TextureLayout::CopySrc => BarrierSync::COPY,
            TextureLayout::Undefined => all_texture_stages,
            TextureLayout::General => all_texture_stages,
            TextureLayout::GeneralReadOnly => all_texture_stages,
            TextureLayout::Sampled | TextureLayout::Storage => BarrierSync::TASK_SHADER
                | BarrierSync::MESH_SHADER
                | BarrierSync::COMPUTE_SHADER
                | BarrierSync::RAY_TRACING_SHADER
                | BarrierSync::VERTEX_SHADER
                | BarrierSync::FRAGMENT_SHADER,
            TextureLayout::Present => BarrierSync::empty(), // Presenting is synchronized through a semaphore
            TextureLayout::RenderTarget => BarrierSync::RENDER_TARGET,
            TextureLayout::DepthStencilRead | TextureLayout::DepthStencilReadWrite => BarrierSync::LATE_DEPTH | BarrierSync::EARLY_DEPTH,
            TextureLayout::ResolveSrc | TextureLayout::ResolveDst => BarrierSync::RESOLVE,
        };
        sync_stage.contains(stages)
    }

    pub fn merge_layouts(old_layout: TextureLayout, new_layout: TextureLayout) -> TextureLayout {
        if old_layout == TextureLayout::Undefined {
            return new_layout;
        }

        if (old_layout == TextureLayout::DepthStencilRead && new_layout == TextureLayout::Sampled)
            || (old_layout == TextureLayout::Sampled
                && new_layout == TextureLayout::DepthStencilRead)
        {
            return TextureLayout::DepthStencilRead;
        }

        if old_layout == new_layout {
            return old_layout;
        }

        return TextureLayout::General;
    }
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum TextureDimension {
    Dim1D,
    Dim2D,
    Dim3D,
    Dim1DArray,
    Dim2DArray,
    Cube,
    CubeArray,
}

impl TextureDimension {
    pub fn has_y_dimension(&self) -> bool {
        match self {
            Self::Dim1D | Self::Dim1DArray => false,
            _ => true,
        }
    }

    pub fn has_z_dimension(&self) -> bool {
        match self {
            Self::Dim3D => true,
            _ => false,
        }
    }
}

#[derive(Debug, Clone)]
pub enum TextureError {
    OutOfMemory(OutOfMemoryError),
    Unsupported,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
pub struct TextureInfo {
    pub dimension: TextureDimension,
    pub format: Format,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub mip_levels: u32,
    pub array_length: u32,
    pub samples: SampleCount,
    pub usage: TextureUsage,
    pub supports_srgb: bool,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
pub enum Filter {
    Linear,
    Nearest,
    Min,
    Max,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
pub enum AddressMode {
    Repeat,
    MirroredRepeat,
    ClampToEdge,
    ClampToBorder,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
pub enum TexturePlane {
    Primary,
    Secondary, // Only used for stencil in depth stencil formats for now
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
#[repr(u8)]
pub enum TextureComponent {
    R = 0, G = 1, B = 2, A = 3,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
pub struct TextureSwizzle {
    pub r: TextureComponent,
    pub g: TextureComponent,
    pub b: TextureComponent,
    pub a: TextureComponent,
}

impl Default for TextureSwizzle {
    fn default() -> Self {
        Self {
            r: TextureComponent::R,
            g: TextureComponent::G,
            b: TextureComponent::B,
            a: TextureComponent::A,
        }
    }
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
pub struct TextureViewInfo {
    pub base_mip_level: u32,
    pub mip_level_length: u32,
    pub base_array_layer: u32,
    pub array_layer_length: u32,
    pub plane: TexturePlane,
    pub swizzle: TextureSwizzle,
    pub format: Option<Format>,
}

impl Default for TextureViewInfo {
    fn default() -> Self {
        Self {
            base_mip_level: 0,
            mip_level_length: 1,
            base_array_layer: 0,
            array_layer_length: 1,
            plane: TexturePlane::Primary,
            swizzle: TextureSwizzle::default(),
            format: None,
        }
    }
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
pub struct TextureSubresource {
    pub array_layer: u32,
    pub mip_level: u32,
}

#[derive(Clone)]
pub struct SamplerInfo {
    pub mag_filter: Filter,
    pub min_filter: Filter,
    pub mip_filter: Filter,
    pub address_mode_u: AddressMode,
    pub address_mode_v: AddressMode,
    pub address_mode_w: AddressMode,
    pub mip_bias: f32,
    pub max_anisotropy: f32,
    pub compare_op: Option<CompareFunc>,
    pub min_lod: f32,
    pub max_lod: Option<f32>,
}

pub trait Texture: PartialEq + Eq {
    fn info(&self) -> &TextureInfo;
    unsafe fn can_be_written_directly(&self) -> bool;
}

pub trait TextureView: PartialEq + Eq {
    fn texture_info(&self) -> &TextureInfo;
    fn info(&self) -> &TextureViewInfo;
}

pub trait Sampler {
    fn info(&self) -> &SamplerInfo;
}
