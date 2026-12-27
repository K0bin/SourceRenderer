macro_rules! shader_path {
    ($shader_name:literal) => {{
        let _ = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/shaders/", $shader_name, ".glsl"));
        if cfg!(target_arch = "wasm32") {
            concat!("shaders_built/", $shader_name, ".json")
        } else {
            concat!(env!("SHADERS_BUILT_DIR"), "/", $shader_name, ".json")
        }
    }};
}

use shader_path;

mod renderer;

mod command;
mod drawable;
mod ecs;
mod light;
mod render_path;
mod renderer_culling;
mod renderer_plugin;
mod renderer_resources;
mod renderer_scene;

use command::ImguiFrameSnapshot;

pub mod asset;
pub(crate) mod passes;
mod vertex;

pub use self::command::RendererCommand;
pub use self::drawable::{DrawablePart, RendererStaticDrawable, VolumeDrawableTransparencyMode};
pub use self::ecs::{
    DirectionalLightComponent, Lightmap, PointLightComponent, StaticRenderableComponent,
    VolumeMeshInstance, VolumeRendererOptions, AmbientOcclusionOption,
    VolumeRenderMode,
};
pub use self::light::PointLight;
pub use self::renderer::Renderer;
pub use self::renderer_plugin::*;
pub use self::vertex::Vertex;
