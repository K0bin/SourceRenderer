use std::any::Any;
use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;
#[cfg(target_arch = "wasm32")]
use web_time::Duration;

use super::asset::{RendererAssets, RendererAssetsReadOnly, RendererTexture};
use super::renderer_resources::RendererResources;
use super::renderer_scene::RendererScene;
use crate::graphics::{Backbuffer, BufferRef, GraphicsContext, *};
use sourcerenderer_core::gpu::GPUMaybeSend;

pub struct SceneInfo<'a> {
    pub scene: &'a RendererScene,
    pub active_view_index: usize,
    pub vertex_positions_buffer: BufferRef<'a>,
    pub vertex_attributes_buffer: BufferRef<'a>,
    pub index_buffer: BufferRef<'a>,
    pub lightmap: Option<&'a RendererTexture>,
}

pub struct FrameInfo {
    pub frame: u64,
    pub delta: Duration,
}

pub struct RenderPassParameters<'a> {
    pub device: &'a Device,
    pub scene: &'a SceneInfo<'a>,
    pub resources: &'a mut RendererResources,
    pub assets: &'a RendererAssetsReadOnly<'a>,
}

pub struct RenderPathResult {
    pub cmd_buffer: FinishedCommandBuffer,
    pub backbuffer: Option<Arc<Backbuffer>>,
}

pub trait RenderPath: Any + GPUMaybeSend {
    fn is_gpu_driven(&self) -> bool;
    fn write_occlusion_culling_results(&self, frame: u64, bitset: &mut Vec<u32>);
    fn on_swapchain_changed(&mut self, swapchain: &Swapchain);
    fn is_ready(&self, assets: &RendererAssetsReadOnly) -> bool;
    fn render(
        &mut self,
        device: &Device,
        context: &mut GraphicsContext,
        swapchain: &mut Swapchain,
        scene: &SceneInfo,
        frame_info: &FrameInfo,
        resources: &mut RendererResources,
        assets: &RendererAssets,
    ) -> Result<RenderPathResult, SwapchainError>;

    fn recreate_swapchain(
        &mut self,
        context: &mut GraphicsContext,
        new_swapchain: &mut Swapchain,
        resources: &mut RendererResources,
    );
}

pub struct NoOpRenderPath;

impl RenderPath for NoOpRenderPath {
    fn is_gpu_driven(&self) -> bool {
        false
    }
    fn write_occlusion_culling_results(&self, _frame: u64, _bitset: &mut Vec<u32>) {}
    fn on_swapchain_changed(&mut self, _swapchain: &Swapchain) {}
    fn is_ready(&self, _asset_manager: &RendererAssetsReadOnly) -> bool {
        true
    }
    fn render(
        &mut self,
        _device: &Device,
        context: &mut GraphicsContext,
        swapchain: &mut Swapchain,
        _scene: &SceneInfo,
        _frame_info: &FrameInfo,
        _resources: &mut RendererResources,
        _assets: &RendererAssets,
    ) -> Result<RenderPathResult, SwapchainError> {
        let backbuffer = swapchain.next_backbuffer()?;
        let mut cmd_buffer = context.get_command_buffer(QueueType::Graphics);
        cmd_buffer.barrier(&[Barrier::RawTextureBarrier {
            old_sync: BarrierSync::all(),
            new_sync: BarrierSync::all(),
            old_layout: TextureLayout::Undefined,
            new_layout: TextureLayout::Present,
            old_access: BarrierAccess::empty(),
            new_access: BarrierAccess::empty(),
            texture: swapchain.backbuffer_handle(&backbuffer),
            range: BarrierTextureRange::default(),
            queue_ownership: None,
        }]);
        Ok(RenderPathResult {
            cmd_buffer: cmd_buffer.finish(),
            backbuffer: Some(backbuffer),
        })
    }

    fn recreate_swapchain(
        &mut self,
        _context: &mut GraphicsContext,
        _new_swapchain: &mut Swapchain,
        _resources: &mut RendererResources,
    ) {
    }
}
