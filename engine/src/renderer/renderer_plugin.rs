use std::mem::ManuallyDrop;
use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::thread::JoinHandle;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

use bevy_app::{App, AppExit, Last};
use bevy_ecs::change_detection::{DetectChanges, Tick};
use bevy_ecs::entity::Entity;
use bevy_ecs::lifecycle::RemovedComponents;
use bevy_ecs::message::{Message, MessageWriter};
#[allow(unused_imports)]
use bevy_ecs::prelude::{IntoScheduleConfigs, Resource};
use bevy_ecs::schedule::SystemSet;
#[allow(unused_imports)]
use bevy_ecs::system::{NonSend, NonSendMut, Query, Res, ResMut};
use bevy_ecs::system::SystemChangeTick;
use bevy_ecs::world::Ref;
#[allow(unused_imports)]
use bevy_platform::cell::SyncCell;
use bevy_transform::components::GlobalTransform;
use sourcerenderer_core::Vec2UI;
use sourcerenderer_core::console::Console;
use sourcerenderer_core::gpu::Surface as _;
use sourcerenderer_core::platform::{GraphicsPlatform, Window};

use super::renderer::{RendererReceiver, RendererSender};
use super::{DirectionalLightComponent, PointLightComponent, Renderer, StaticRenderableComponent};
use crate::asset::{AssetManager, AssetManagerECSResource};
use crate::engine::{ConsoleResource, TICK_RATE, WindowState};
use crate::graphics::{
    APIInstance, ActiveBackend, Adapter, AdapterType, Instance, Surface, Swapchain,
};
use crate::transform::InterpolatedTransform;
#[cfg(target_arch = "wasm32")]
use crate::wasm::thread::JoinHandle;
use crate::{ActiveCamera, Camera, EngineLoopFuncResult};
#[cfg(target_arch = "wasm32")]
use web_time::Duration;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RendererType {
    VolumeUniProject,
    Regular,
    Compat,
}

#[allow(unused)]
#[derive(Message)]
struct WindowSizeChangedEvent {
    size: Vec2UI,
}

#[allow(unused)]
#[derive(Message)]
struct WindowMinimized {}

pub fn window_changed(app: &App, window_state: WindowState) {
    #[cfg(not(feature = "non_send_gpu"))]
    let resource = app.world().get_resource::<RendererResourceWrapper>();
    #[cfg(feature = "non_send_gpu")]
    let resource = app.world().get_non_send::<RendererResourceWrapper>();
    if let Some(resource) = resource {
        // It might not be finished initializing yet.
        resource.sender.window_changed(window_state);
    }
}

#[cfg(not(feature = "non_send_gpu"))]
#[derive(Resource)]
struct RendererResourceWrapper {
    sender: ManuallyDrop<RendererSender>,
    last_unsaturated_tick: Tick,
    is_saturated: bool,
    renderer: Option<SyncCell<Renderer>>,
    thread_handle: Option<JoinHandle<()>>,
}

#[cfg(feature = "non_send_gpu")]
struct RendererResourceWrapper {
    sender: ManuallyDrop<RendererSender>,
    last_unsaturated_tick: Tick,
    is_saturated: bool,
    renderer: Option<SyncCell<Renderer>>,
    thread_handle: Option<JoinHandle<()>>,
}

impl Drop for RendererResourceWrapper {
    fn drop(&mut self) {
        unsafe {
            ManuallyDrop::drop(&mut self.sender);
        }

        let handle = self.thread_handle.take();
        if let Some(handle) = handle {
            if handle.join().is_err() {
                log::error!("Renderer thread panicked");
            }
        }
    }
}

#[allow(unused)]
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
struct SyncSet;

#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
struct ExtractSet;

pub fn install_systems(app: &mut App, renderer_type: RendererType) {
    if renderer_type == RendererType::VolumeUniProject {
        app.insert_resource(VolumeRendererOptions::default());
        app.add_systems(
            Last,
            (extract_volume_renderer_options,)
                .in_set(ExtractSet)
                .after(SyncSet),
        );
    }

    app.add_systems(Last, (begin_frame).in_set(SyncSet));
    app.add_systems(
        Last,
        (
            extract_camera,
            extract_static_renderables,
            extract_volume_renderables,
            extract_point_lights,
            extract_directional_lights,
            extract_ui_data,
        )
            .in_set(ExtractSet)
            .after(SyncSet),
    );
    app.add_systems(Last, end_frame.after(ExtractSet));
}

#[cfg(not(feature = "non_send_gpu"))]
type RendererResourceAccessor<'a> = Res<'a, RendererResourceWrapper>;
#[cfg(feature = "non_send_gpu")]
type RendererResourceAccessor<'a> = NonSend<'a, RendererResourceWrapper>;

#[cfg(not(feature = "non_send_gpu"))]
type RendererResourceAccessorMut<'a> = ResMut<'a, RendererResourceWrapper>;
#[cfg(feature = "non_send_gpu")]
type RendererResourceAccessorMut<'a> = NonSendMut<'a, RendererResourceWrapper>;

pub fn insert_resources<P: GraphicsPlatform<ActiveBackend>>(
    app: &mut App,
    window: &impl Window<ActiveBackend>,
    renderer_type: RendererType,
) {
    let console_resource = app.world().resource::<ConsoleResource>();
    let asset_manager_resource = app.world().resource::<AssetManagerECSResource>();

    let (sender, receiver) = Renderer::new_channel();

    let (renderer, join_handle) = if use_render_thread() {
        log::info!("Using a render thread");

        let handle = start_render_thread::<P>(
            window,
            receiver,
            &asset_manager_resource,
            &console_resource.0,
            renderer_type,
        );
        (None, Some(handle))
    } else {
        log::info!("Running renderer on application thread");

        let instance = P::create_instance(false).unwrap();
        let surface = window.create_surface(&instance);
        (
            Some(create_renderer(
                receiver,
                instance,
                surface,
                window.width(),
                window.height(),
                &asset_manager_resource,
                &console_resource.0,
                renderer_type,
            )),
            None,
        )
    };

    let wrapper = RendererResourceWrapper {
        sender: ManuallyDrop::new(sender),
        last_unsaturated_tick: Tick::default(),
        is_saturated: false,
        renderer: renderer.map(|r| SyncCell::new(r)),
        thread_handle: join_handle,
    };
    #[cfg(not(feature = "non_send_gpu"))]
    app.insert_resource(wrapper);
    #[cfg(feature = "non_send_gpu")]
    app.insert_non_send(wrapper);
}

#[cfg(not(target_arch = "wasm32"))]
fn use_render_thread() -> bool {
    true
}

#[cfg(not(target_arch = "wasm32"))]
fn start_render_thread<P: GraphicsPlatform<ActiveBackend>>(
    window: &impl Window<ActiveBackend>,
    receiver: RendererReceiver,
    asset_manager: &Arc<AssetManager>,
    console: &Arc<Console>,
    renderer_type: RendererType,
) -> std::thread::JoinHandle<()> {
    let c_asset_manager = asset_manager.clone();
    let c_console = console.clone();

    let instance = P::create_instance(false).unwrap();
    let surface = window.create_surface(&instance);
    let width = window.width();
    let height = window.height();

    std::thread::Builder::new()
        .name("RenderThread".to_string())
        .spawn(move || {
            log::trace!("Started renderer thread");

            let mut renderer = create_renderer(
                receiver,
                instance,
                surface,
                width,
                height,
                &c_asset_manager,
                &c_console,
                renderer_type,
            );

            'renderer_loop: loop {
                bevy_tasks::IoTaskPool::get().with_local_executor(|e| {
                    e.try_tick();
                });
                bevy_tasks::AsyncComputeTaskPool::get().with_local_executor(|e| {
                    e.try_tick();
                });
                bevy_tasks::ComputeTaskPool::get().with_local_executor(|e| {
                    e.try_tick();
                });

                let mut result = EngineLoopFuncResult::Exit;
                crate::autoreleasepool(|| {
                    result = renderer.render();
                });
                if result == EngineLoopFuncResult::Exit {
                    break 'renderer_loop;
                }
            }
        })
        .unwrap()
}

fn extract_camera(
    mut events: MessageWriter<AppExit>,
    renderer: RendererResourceAccessor,
    active_camera: Res<ActiveCamera>,
    camera_entities: Query<(&InterpolatedTransform, &Camera, &GlobalTransform)>,
) {
    if renderer.is_saturated {
        return;
    }

    if let Ok((interpolated, camera, transform)) = camera_entities.get(active_camera.0) {
        if camera.interpolate_rotation {
            let result = renderer
                .sender
                .update_camera_transform(interpolated.0, camera.fov);

            if result.is_err() {
                let _ = events.write(AppExit::from_code(1));
            }
        } else {
            let mut combined_transform = transform.affine();
            combined_transform.translation = interpolated.0.translation;
            let result = renderer
                .sender
                .update_camera_transform(combined_transform, camera.fov);

            if result.is_err() {
                let _ = events.write(AppExit::from_code(1));
            }
        }
    }
}

fn extract_static_renderables(
    mut events: MessageWriter<AppExit>,
    renderer: RendererResourceAccessor,
    static_renderables: Query<(
        Entity,
        Ref<StaticRenderableComponent>,
        Ref<InterpolatedTransform>,
    )>,
    mut removed_static_renderables: RemovedComponents<StaticRenderableComponent>,
) {
    for (entity, renderable, transform) in static_renderables.iter() {
        if renderable.is_added() || transform.is_added() {
            let result = renderer.sender.register_static_renderable(
                entity,
                transform.as_ref(),
                renderable.as_ref(),
            );

            if result.is_err() {
                let _ = events.write(AppExit::from_code(1));
            }
        } else if !renderer.is_saturated && transform.is_changed_after(renderer.last_unsaturated_tick) {
            let result = renderer.sender.update_transform(entity, transform.0);

            if result.is_err() {
                let _ = events.write(AppExit::from_code(1));
            }
        }
    }

    if !removed_static_renderables.is_empty() {
        log::debug!(
            "Removing {} static renderables",
            removed_static_renderables.len()
        );
    }
    for entity in removed_static_renderables.read() {
        let result = renderer.sender.unregister_static_renderable(entity);

        if result.is_err() {
            let _ = events.write(AppExit::from_code(1));
        }
    }
}

fn extract_point_lights(
    mut events: MessageWriter<AppExit>,
    renderer: RendererResourceAccessor,
    point_lights: Query<(Entity, Ref<PointLightComponent>, Ref<InterpolatedTransform>)>,
    mut removed_point_lights: RemovedComponents<PointLightComponent>,
) {
    for (entity, light, transform) in point_lights.iter() {
        if light.is_added() || transform.is_added() {
            let result =
                renderer
                    .sender
                    .register_point_light(entity, transform.as_ref(), light.as_ref());

            if result.is_err() {
                let _ = events.write(AppExit::from_code(1));
            }
        } else if !renderer.is_saturated && transform.is_changed_after(renderer.last_unsaturated_tick) {
            let result = renderer.sender.update_transform(entity, transform.0);

            if result.is_err() {
                let _ = events.write(AppExit::from_code(1));
            }
        }
    }

    for entity in removed_point_lights.read() {
        let result = renderer.sender.unregister_point_light(entity);

        if result.is_err() {
            let _ = events.write(AppExit::from_code(1));
        }
    }
}

fn extract_directional_lights(
    mut events: MessageWriter<AppExit>,
    renderer: RendererResourceAccessor,
    directional_lights: Query<(
        Entity,
        Ref<DirectionalLightComponent>,
        Ref<InterpolatedTransform>,
    )>,
    mut removed_directional_lights: RemovedComponents<DirectionalLightComponent>,
) {
    for (entity, light, transform) in directional_lights.iter() {
        if light.is_added() || transform.is_added() {
            let result = renderer.sender.register_directional_light(
                entity,
                transform.as_ref(),
                light.as_ref(),
            );

            if result.is_err() {
                let _ = events.write(AppExit::from_code(1));
            }
        } else if !renderer.is_saturated && transform.is_changed_after(renderer.last_unsaturated_tick) {
            let result = renderer.sender.update_transform(entity, transform.0);

            if result.is_err() {
                let _ = events.write(AppExit::from_code(1));
            }
        }
    }

    for entity in removed_directional_lights.read() {
        let result = renderer.sender.unregister_directional_light(entity);

        if result.is_err() {
            let _ = events.write(AppExit::from_code(1));
        }
    }
}

fn extract_volume_renderables(
    mut events: MessageWriter<AppExit>,
    renderer: RendererResourceAccessor,
    static_renderables: Query<(Entity, Ref<VolumeMeshInstance>, Ref<InterpolatedTransform>)>,
    mut removed_static_renderables: RemovedComponents<VolumeMeshInstance>,
) {
    for (entity, renderable, transform) in static_renderables.iter() {
        if renderable.is_added() || transform.is_added() {
            let result = renderer.sender.register_volume_renderable(
                entity,
                transform.as_ref(),
                renderable.as_ref(),
            );

            if result.is_err() {
                let _ = events.write(AppExit::from_code(1));
            }
        } else if !renderer.is_saturated {
            if renderable.is_changed_after(renderer.last_unsaturated_tick) {
                let result = renderer
                    .sender
                    .update_volume_renderable(entity, &renderable);
                if result.is_err() {
                    let _ = events.write(AppExit::from_code(1));
                }
            }

            if transform.is_changed_after(renderer.last_unsaturated_tick) {
                let result = renderer.sender.update_transform(entity, transform.0);
                if result.is_err() {
                    let _ = events.write(AppExit::from_code(1));
                }
            }
        }
    }

    if !removed_static_renderables.is_empty() {
        log::debug!(
            "Removing {} static renderables",
            removed_static_renderables.len()
        );
    }
    for entity in removed_static_renderables.read() {
        let result = renderer.sender.unregister_volume_renderable(entity);

        if result.is_err() {
            let _ = events.write(AppExit::from_code(1));
        }
    }
}

fn extract_volume_renderer_options(
    mut events: MessageWriter<AppExit>,
    renderer: RendererResourceAccessor,
    options: Res<VolumeRendererOptions>,
) {
    let result = renderer.sender.update_volume_renderer_options(&options);

    if result.is_err() {
        let _ = events.write(AppExit::from_code(1));
    }
}

#[cfg(target_arch = "wasm32")]
fn extract_ui_data(_events: MessageWriter<AppExit>, _renderer: RendererResourceAccessor) {}

#[cfg(not(target_arch = "wasm32"))]
fn extract_ui_data(
    mut events: MessageWriter<AppExit>,
    renderer: RendererResourceAccessor,
    mut res: NonSendMut<DearImgui>,
) {
    let snapshot_opt = res.draw_data();
    if snapshot_opt.is_none() {
        return;
    }
    let snapshot = snapshot_opt.unwrap();
    let result = renderer.sender.update_ui_data(snapshot);

    if result.is_err() {
        let _ = events.write(AppExit::from_code(1));
    }
}

#[allow(unused_mut)]
fn end_frame(mut events: MessageWriter<AppExit>, mut renderer: RendererResourceAccessorMut, tick: SystemChangeTick) {
    if renderer.is_saturated {
        return;
    }

    renderer.last_unsaturated_tick = tick.this_run();

    if !renderer.is_saturated {
        let result = renderer.sender.end_frame();
        if result.is_err() {
            let _ = events.write(AppExit::from_code(1));
        }
    }

    if let Some(renderer) = renderer.renderer.as_mut() {
        let frame_result = renderer.get().render();
        if frame_result == EngineLoopFuncResult::Exit {
            let _ = events.write(AppExit::from_code(1));
        }
    }
}

#[allow(unused)]
fn begin_frame(mut renderer: RendererResourceAccessorMut) {
    // Unblock regularly so the fixed time systems can run.
    // All rendering systems check if the renderer is saturated before sending new commands.
    if renderer.renderer.is_none() {
        renderer.sender.wait_until_available(Duration::from_micros(
            1000000u64 / 4u64 / (TICK_RATE as u64),
        ));
    }

    // Update saturated only at the beginning of the frame to avoid inconsistent
    // states caused by the renderer suddenly becoming available in the middle of an update.
    renderer.is_saturated = renderer.sender.is_saturated();
}

fn create_renderer(
    receiver: RendererReceiver,
    instance: APIInstance,
    surface: Surface,
    swapchain_width: u32,
    swapchain_height: u32,
    asset_manager: &Arc<AssetManager>,
    console: &Arc<Console>,
    renderer_type: RendererType,
) -> Renderer {
    let instance = Instance::new(instance);
    let adapter = pick_adapter(instance.list_adapters());
    let device = adapter.create_device(&surface);

    let core_swapchain = unsafe {
        surface
            .create_swapchain(device.handle(), swapchain_width, swapchain_height, true, false)
            .unwrap()
    };
    let swapchain = Swapchain::new(core_swapchain, &device);

    Renderer::new(
        &device,
        swapchain,
        receiver,
        asset_manager,
        console,
        renderer_type,
    )
}

fn pick_adapter(adapters: &[Adapter]) -> &Adapter {
    for adapter in adapters {
        if adapter.adapter_type() == AdapterType::Discrete {
            return adapter;
        }
    }
    for adapter in adapters {
        if adapter.adapter_type() == AdapterType::Integrated {
            return adapter;
        }
    }
    adapters.first().expect("No adapter found")
}

#[cfg(target_arch = "wasm32")]
mod wasm {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use sourcerenderer_webgpu::{WebGPUInstance, WebGPUSurface};
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;
    use web_sys::{DedicatedWorkerGlobalScope, OffscreenCanvas};

    use super::*;
    use crate::AsyncCounter;

    pub fn start_render_thread<P: GraphicsPlatform<ActiveBackend>>(
        window: &impl Window<ActiveBackend>,
        receiver: RendererReceiver,
        asset_manager: &Arc<AssetManager>,
        console: &Arc<Console>,
        renderer_type: RendererType,
    ) -> crate::wasm::thread::JoinHandle<()> {
        log::info!("Using WASM render thread");
        let c_asset_manager = asset_manager.clone();
        let c_console = console.clone();

        let dummy_instance = P::create_instance(false).unwrap();
        let surface = window.create_surface(&dummy_instance);
        let width = window.width();
        let height = window.height();

        crate::wasm::thread::spawn_with_js_val(
            async move |data| {
                WebGPUInstance::async_init().await.unwrap();
                let scope: DedicatedWorkerGlobalScope = js_sys::global().dyn_into().unwrap();
                let canvas: OffscreenCanvas = data.dyn_into().unwrap();
                let instance = WebGPUInstance::new(false);
                let surface = WebGPUSurface::new(canvas).unwrap();

                let counter = Arc::new(AsyncCounter::new(0));
                counter.increment();

                let mut renderer = create_renderer(
                    receiver,
                    instance,
                    surface,
                    width,
                    height,
                    &c_asset_manager,
                    &c_console,
                    renderer_type,
                );

                let c_counter = counter.clone();
                let c_scope = scope.clone();
                let animation_id = Rc::new(Cell::new(0i32));
                let render_function = Rc::new(RefCell::new(None));
                let c_render_function = render_function.clone();
                let c_animation_id = animation_id.clone();
                *render_function.borrow_mut() = Some(Closure::new(move || {
                    let result = renderer.render();
                    if result == EngineLoopFuncResult::Exit {
                        // Clean up circular reference
                        let _ = c_render_function.borrow_mut().take();
                        c_counter.set(0);
                    } else {
                        let render_function_borrow = c_render_function.borrow();
                        let render_function_ref: &Closure<dyn FnMut()> =
                            render_function_borrow.as_ref().unwrap();
                        let id = c_scope
                            .request_animation_frame(render_function_ref.as_ref().unchecked_ref())
                            .unwrap();
                        c_animation_id.replace(id);
                    }
                }));

                let render_function_borrow = render_function.borrow();
                let render_function_ref: &Closure<dyn FnMut()> =
                    render_function_borrow.as_ref().unwrap();
                let id = scope
                    .request_animation_frame(render_function_ref.as_ref().unchecked_ref())
                    .unwrap();
                animation_id.replace(id);

                counter.wait_for_zero().await;
                let final_id = animation_id.take();
                if final_id != 0 {
                    let _ = scope.cancel_animation_frame(final_id);
                }
            },
            surface.take_canvas().into(),
            Some("RenderThread"),
        )
    }
}

use crate::renderer::ecs::{VolumeMeshInstance, VolumeRendererOptions};

#[cfg(not(target_arch = "wasm32"))]
use crate::dear_imgui::DearImgui;
#[cfg(target_arch = "wasm32")]
use crate::wasm::supports_threads as use_render_thread;
#[cfg(target_arch = "wasm32")]
use wasm::start_render_thread;
