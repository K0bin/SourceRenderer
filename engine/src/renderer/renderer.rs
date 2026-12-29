use std::any::Any;
use std::sync::Arc;

use super::ImguiFrameSnapshot;
use bevy_ecs::entity::Entity;
use bevy_math::Affine3A;
use crossbeam_channel::{Receiver, SendError, Sender, TryRecvError, unbounded};
use sourcerenderer_core::Vec3;
use sourcerenderer_core::console::Console;
use web_time::{Duration, Instant};

use super::asset::{RendererAssets, MESH_ATTRIBUTE_COUNT};
use super::drawable::{
    RendererStaticDrawable, RendererVolumeDrawable, make_camera_proj, make_camera_view,
};
use super::ecs::{
    DirectionalLightComponent, PointLightComponent, VolumeMeshInstance, VolumeRendererOptions,
};
use super::light::DirectionalLight;
#[cfg(not(target_arch = "wasm32"))]
use super::passes::modern::ModernRenderer;
#[allow(unused_imports)]
use super::passes::web::WebRenderer;
use super::render_path::{FrameInfo, RenderPath, SceneInfo};
use super::renderer_culling::update_visibility;
use super::renderer_resources::RendererResources;
use super::renderer_scene::RendererScene;
use super::{PointLight, RendererType, StaticRenderableComponent};
use crate::asset::{AssetLoadPriority, AssetManager, AssetType};
use crate::engine::{EngineLoopFuncResult, WindowState};
use crate::graphics::*;
use crate::renderer::command::RendererCommand;
#[allow(unused_imports)]
use crate::renderer::passes::volume::VolumeRenderer;
use crate::transform::InterpolatedTransform;
use crate::{Condvar, Mutex};

struct RendererState {
    queued_frames_counter: Mutex<u32>, // we need the mutex for the condvar anyway
    cond_var: Condvar,
}

pub struct RendererSender {
    sender: Option<Sender<RendererCommand>>,
    state: Arc<RendererState>,
}

pub struct RendererReceiver {
    receiver: Receiver<RendererCommand>,
    state: Arc<RendererState>,
}

#[derive(Debug, Hash, Clone, Copy, PartialEq, Eq)]
enum ReceiveMessagesResult {
    FrameCompleted,
    Quit,
    Empty,
}

pub trait MaybeSendRenderPath: RenderPath + sourcerenderer_core::gpu::GPUMaybeSend {}
pub type BoxedRenderPath = Box<dyn MaybeSendRenderPath>;

pub struct Renderer {
    device: Arc<Device>,
    receiver: RendererReceiver,
    resources: RendererResources,
    scene: RendererScene,
    context: GraphicsContext,
    swapchain: Arc<Mutex<Swapchain>>,
    render_path: Box<dyn RenderPath>,
    assets: RendererAssets,
    last_frame: Instant,
    frame: u64,
    was_ready: bool,
}

impl Drop for Renderer {
    fn drop(&mut self) {
        let mut counter_guard = self.receiver.state.queued_frames_counter.lock().unwrap();
        *counter_guard = 0;
        self.receiver.state.cond_var.notify_all();
    }
}

impl Renderer {
    pub fn new_channel() -> (RendererSender, RendererReceiver) {
        let (sender, receiver) = unbounded::<RendererCommand>();
        let state = Arc::new(RendererState {
            queued_frames_counter: Mutex::new(0),
            cond_var: Condvar::new(),
        });
        let renderer_sender = RendererSender {
            sender: Some(sender),
            state: state.clone(),
        };
        let renderer_receiver = RendererReceiver { state, receiver };
        (renderer_sender, renderer_receiver)
    }

    pub fn new(
        device: &Arc<Device>,
        swapchain: Swapchain,
        receiver: RendererReceiver,
        asset_manager: &Arc<AssetManager>,
        _console: &Arc<Console>,
        renderer_type: RendererType,
    ) -> Self {
        log::info!(
            "Initializing renderer with {} backend",
            crate::graphics::ActiveBackend::name()
        );

        let mut context: GraphicsContext = device.create_context();

        let mut resources = RendererResources::new(device);

        let assets = RendererAssets::new(device, asset_manager);

        log::trace!("Initializing render path");
        let render_path: Box<dyn RenderPath>;

        #[cfg(target_arch = "wasm32")]
        {
            render_path = {
                assert_eq!(renderer_type, RendererType::Compat);
                Box::new(WebRenderer::new(
                    device,
                    &swapchain,
                    &mut context,
                    &mut resources,
                    &assets,
                ))
            };
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            render_path = match renderer_type {
                RendererType::Regular => Box::new(ModernRenderer::new(
                    device,
                    &swapchain,
                    &mut context,
                    &mut resources,
                    &assets,
                )) as Box<dyn RenderPath>,
                RendererType::Compat => Box::new(WebRenderer::new(
                    device,
                    &swapchain,
                    &mut context,
                    &mut resources,
                    &assets,
                )) as Box<dyn RenderPath>,
                RendererType::VolumeUniProject => Box::new(VolumeRenderer::new(
                    device,
                    &swapchain,
                    &mut context,
                    &mut resources,
                    &assets,
                )) as Box<dyn RenderPath>,
            };
        }

        let mut scene = RendererScene::new();
        scene.main_view_mut().aspect_ratio =
            (swapchain.width() as f32) / (swapchain.height() as f32);

        Self {
            device: device.clone(),
            receiver,
            resources,
            scene,
            swapchain: Arc::new(Mutex::new(swapchain)),
            context,
            render_path,
            assets,
            last_frame: Instant::now(),
            frame: 0u64,
            was_ready: false,
        }
    }

    #[allow(unused)]
    #[inline(always)]
    pub(crate) fn instance(&self) -> &Arc<Instance> {
        self.device.instance()
    }

    #[inline(always)]
    pub fn device(&self) -> &Arc<Device> {
        &self.device
    }

    pub fn render(&mut self) -> EngineLoopFuncResult {
        self.assets.receive_assets();

        // Flush all submissions from the last frame in case this hasn't happened yet.
        self.device.flush();

        let message_receiving_result = self.receive_messages();
        match message_receiving_result {
            ReceiveMessagesResult::Empty => {
                return EngineLoopFuncResult::KeepRunning;
            }
            ReceiveMessagesResult::Quit => {
                log::info!("Quitting renderer.");
                return EngineLoopFuncResult::Exit;
            }
            ReceiveMessagesResult::FrameCompleted => {}
        }

        if !self.is_ready() {
            // The shaders aren't ready to be used yet. Quit after handling messages.
            // Skip this frame.
            let mut counter_guard = self.receiver.state.queued_frames_counter.lock().unwrap();
            *counter_guard -= 1;
            return EngineLoopFuncResult::KeepRunning;
        } else if !self.was_ready {
            self.was_ready = true;
            log::info!("Renderer is ready now.");
        }

        let delta = Instant::now().duration_since(self.last_frame);
        self.last_frame = Instant::now();

        let frame_info = FrameInfo {
            frame: self.frame,
            delta,
        };

        // Read assets again in case something came in while we were processing messages
        self.assets.receive_assets();
        // Flush all submissions from the last frame in case this hasn't happened yet.
        self.device.flush();

        {
            let read_assets = self.assets.read();
            update_visibility(&mut self.scene, &read_assets);
        }

        let attribute_buffers = self.assets.attribute_buffers();
        let attribute_buffer_refs: [BufferRef; MESH_ATTRIBUTE_COUNT] = [
            BufferRef::Regular(&attribute_buffers[0]),
            BufferRef::Regular(&attribute_buffers[1]),
            BufferRef::Regular(&attribute_buffers[2]),
            BufferRef::Regular(&attribute_buffers[3]),
            BufferRef::Regular(&attribute_buffers[4]),
            BufferRef::Regular(&attribute_buffers[5]),
            BufferRef::Regular(&attribute_buffers[6]),
        ];

        let scene_info = SceneInfo {
            scene: &self.scene,
            active_view_index: 0,
            attribute_buffers: attribute_buffer_refs,
            index_buffer: BufferRef::Regular(self.assets.index_buffer()),
            lightmap: None,
        };

        let mut swapchain_guard = self.swapchain.lock().unwrap();
        let _ = self.context.begin_frame();
        self.assets.bump_frame(&self.context);

        let render_path_result = self.render_path.render(
            &self.device,
            &mut self.context,
            &mut swapchain_guard,
            &scene_info,
            &frame_info,
            &mut self.resources,
            &self.assets,
        );
        std::mem::drop(swapchain_guard);

        self.context.flush_buffer_writes();
        self.device.submit_transfers();
        match render_path_result {
            Ok(result) => {
                if let Some(backbuffer) = result.backbuffer.as_ref() {
                    self.device.wait_for_backbuffer(
                        QueueType::Graphics,
                        &self.swapchain,
                        backbuffer,
                    );
                }

                let _ = self.device.submit(QueueType::Graphics, result.cmd_buffer);

                if let Some(backbuffer) = result.backbuffer {
                    self.device.signal_backbuffer(
                        QueueType::Graphics,
                        &self.swapchain,
                        &backbuffer,
                    );
                    self.device
                        .present(QueueType::Graphics, &self.swapchain, backbuffer);
                }
            }
            Err(_swapchain_err) => {
                let mut swapchain_guard = self.swapchain.lock().unwrap();
                swapchain_guard.recreate();
                self.render_path
                    .recreate_swapchain(&mut self.context, &mut swapchain_guard, &mut self.resources);
            }
        }

        self.context.end_frame();

        let c_device = self.device.clone();
        bevy_tasks::ComputeTaskPool::get()
            .spawn(async move {
                crate::autoreleasepool(|| {
                    c_device.flush();
                });
            })
            .detach();

        // The WASM task pool will only run it after the function returns.
        // By this time the current context texture might be invalidated.
        // So do it immediately.
        #[cfg(target_arch = "wasm32")]
        self.device.flush();

        self.resources.remove_transient_buffers();
        self.resources.swap_history_resources();
        self.frame += 1;

        // Dec queued frame counter
        let mut counter_guard = self.receiver.state.queued_frames_counter.lock().unwrap();
        *counter_guard -= 1;
        self.receiver.state.cond_var.notify_all();

        EngineLoopFuncResult::KeepRunning
    }

    fn receive_messages(&mut self) -> ReceiveMessagesResult {
        let mut message_opt: Option<RendererCommand>;
        let message_res = self.receiver.receiver.try_recv();
        match message_res {
            Ok(message) => {
                message_opt = Some(message);
            }
            Err(err) => {
                return match err {
                    TryRecvError::Disconnected => ReceiveMessagesResult::Quit,
                    TryRecvError::Empty => ReceiveMessagesResult::Empty,
                };
            }
        }

        while message_opt.is_some() {
            let message = message_opt.take().unwrap();
            match message {
                RendererCommand::EndFrame => {
                    return ReceiveMessagesResult::FrameCompleted;
                }

                RendererCommand::UpdateCameraTransform {
                    camera_transform,
                    fov,
                } => {
                    let main_view = self.scene.main_view_mut();
                    main_view.camera_transform = camera_transform;
                    main_view.camera_fov = fov;
                    main_view.old_camera_matrix = main_view.proj_matrix * main_view.view_matrix;
                    let (_, rotation, position) = camera_transform.to_scale_rotation_translation();
                    main_view.camera_position = position;
                    main_view.camera_rotation = rotation;
                    main_view.view_matrix = make_camera_view(position, rotation);
                    main_view.proj_matrix = make_camera_proj(
                        main_view.camera_fov,
                        main_view.aspect_ratio,
                        main_view.near_plane,
                        main_view.far_plane,
                    );
                }

                RendererCommand::UpdateTransform { entity, transform } => {
                    self.scene.update_transform(entity, transform);
                }

                RendererCommand::UpdateVolumeMeshData {
                    entity,
                    min_threshold,
                    texture_path,
                    transparent,
                    texture_lod: lod,
                    render_as_cubes,
                    ray_march_normals,
                    material_path,
                    slice_cut,
                } => {
                    let (texture_handle, _) =
                        self.assets.asset_manager().request_asset(
                            &texture_path,
                            AssetType::Texture,
                            AssetLoadPriority::Normal,
                        );
                    let (texture_min_handle, _) =
                        self.assets.asset_manager().request_asset(
                            &(texture_path.to_string() + "_min"),
                            AssetType::Texture,
                            AssetLoadPriority::Normal,
                        );
                    let (texture_max_handle, _) =
                        self.assets.asset_manager().request_asset(
                            &(texture_path.to_string() + "_max"),
                            AssetType::Texture,
                            AssetLoadPriority::Normal,
                        );
                    let (material_handle, _) =
                        self.assets.asset_manager().request_asset(
                            &material_path,
                            AssetType::Material,
                            AssetLoadPriority::Normal,
                        );
                    self.scene.update_volume_mesh_data(
                        entity,
                        texture_handle.into(),
                        texture_min_handle.into(),
                        texture_max_handle.into(),
                        min_threshold,
                        lod,
                        transparent,
                        render_as_cubes,
                        ray_march_normals,
                        material_handle.into(),
                        slice_cut,
                    );
                }

                RendererCommand::RegisterStatic {
                    model_path,
                    entity,
                    transform,
                    receive_shadows,
                    cast_shadows,
                    can_move,
                } => {
                    let model_handle = self
                        .assets
                        .asset_manager()
                        .get_or_reserve_handle(&model_path, AssetType::Model);
                    self.scene.add_static_drawable(
                        entity,
                        RendererStaticDrawable {
                            entity,
                            transform,
                            old_transform: transform,
                            model: model_handle.into(),
                            receive_shadows,
                            cast_shadows,
                            can_move,
                        },
                    );
                }
                RendererCommand::UnregisterStatic(entity) => {
                    self.scene.remove_static_drawable(entity);
                }

                RendererCommand::RegisterPointLight {
                    entity,
                    transform,
                    intensity,
                } => {
                    self.scene.add_point_light(
                        entity,
                        PointLight {
                            position: transform.transform_vector3(Vec3::new(0f32, 0f32, 0f32)),
                            intensity,
                        },
                    );
                }
                RendererCommand::UnregisterPointLight(entity) => {
                    self.scene.remove_point_light(entity);
                }

                RendererCommand::RegisterDirectionalLight {
                    entity,
                    transform,
                    intensity,
                } => {
                    let (_, rotation, _) = transform.to_scale_rotation_translation();
                    let base_dir = Vec3::new(0f32, 0f32, 1f32);
                    let dir = rotation.mul_vec3(base_dir);
                    self.scene.add_directional_light(
                        entity,
                        DirectionalLight {
                            direction: dir,
                            intensity,
                        },
                    );
                }
                RendererCommand::UnregisterDirectionalLight(entity) => {
                    self.scene.remove_directional_light(entity);
                }
                RendererCommand::RegisterVolume {
                    entity,
                    transform,
                    texture_path,
                    material_path,
                    texture_lod,
                    min_threshold,
                    transparent,
                    render_as_cubes,
                    ray_march_normals,
                    slice_cut,
                } => {
                    let (volume_texture_handle, _) = self.assets.asset_manager().request_asset(
                        &texture_path,
                        AssetType::Texture,
                        AssetLoadPriority::Normal,
                    );
                    let volume_texture_handle_min =
                        self.assets.asset_manager().get_or_reserve_handle(
                            &(texture_path.to_string() + "_min"),
                            AssetType::Texture,
                        );
                    let volume_texture_handle_max =
                        self.assets.asset_manager().get_or_reserve_handle(
                            &(texture_path.to_string() + "_max"),
                            AssetType::Texture,
                        );

                    let (material_handle, _) =
                        self.assets.asset_manager().request_asset(
                            &material_path,
                            AssetType::Material,
                            AssetLoadPriority::Normal,
                        );
                    self.scene.add_volume_drawable(
                        entity,
                        RendererVolumeDrawable {
                            entity,
                            transform,
                            old_transform: transform,
                            min_threshold,
                            transparent,
                            texture_lod,
                            volume_texture: volume_texture_handle.into(),
                            volume_texture_min: volume_texture_handle_min.into(),
                            volume_texture_max: volume_texture_handle_max.into(),
                            material_handle: material_handle.into(),
                            render_as_cubes,
                            ray_march_normals,
                            slice_cut,
                        },
                    );
                }
                RendererCommand::UnregisterVolume(entity) => {
                    self.scene.remove_volume_drawable(entity);
                }
                RendererCommand::SetLightmap(path) => {
                    let handle = self
                        .assets
                        .asset_manager()
                        .get_or_reserve_handle(&path, AssetType::Texture);
                    self.scene.set_lightmap(Some(handle.into()));
                }
                RendererCommand::WindowChanged(window_state) => match window_state {
                    WindowState::Fullscreen(width, height) |
                    WindowState::Window(width, height) => {
                        let mut swapchain = self.swapchain.lock().unwrap();
                        swapchain.size_changed(width, height);

                        let main_view = self.scene.main_view_mut();
                        main_view.aspect_ratio = (width as f32) / (height as f32);
                        main_view.proj_matrix = make_camera_proj(
                            main_view.camera_fov,
                            main_view.aspect_ratio,
                            main_view.near_plane,
                            main_view.far_plane,
                        );
                    }
                    WindowState::Minimized => {}
                },
                RendererCommand::UpdateUIData(snapshot) => {
                    self.scene.set_ui_data(snapshot);
                }
                RendererCommand::UpdateVolumeRendererOptions(options) => {
                    let any_box_ref: &dyn Any = self.render_path.as_ref();
                    let type_id = any_box_ref.type_id();

                    let any_box: &mut dyn Any = self.render_path.as_mut();
                    if let Some(volume_renderer) = any_box.downcast_mut::<VolumeRenderer>() {
                        volume_renderer.update_options(&options, &self.assets);
                    } else {
                        log::error!(
                            "Current renderer doesn't support the received options. Expected: {:?}. Got: {:?}",
                            "VolumeRenderer",
                            type_id
                        );
                    }
                }
            }

            let message_res = self.receiver.receiver.try_recv();
            if let Err(err) = &message_res {
                return match err {
                    TryRecvError::Disconnected => ReceiveMessagesResult::Quit,
                    TryRecvError::Empty => ReceiveMessagesResult::Empty,
                };
            }
            message_opt = message_res.ok();
        }
        ReceiveMessagesResult::Empty
    }

    pub fn set_render_path(&mut self, render_path: BoxedRenderPath) {
        self.render_path = render_path;
    }

    fn is_ready(&self) -> bool {
        self.assets.receive_assets();
        let assets = self.assets.read();
        self.render_path.is_ready(&assets)
    }
}

impl RendererSender {
    pub fn register_static_renderable(
        &self,
        entity: Entity,
        transform: &InterpolatedTransform,
        renderable: &StaticRenderableComponent,
    ) -> Result<(), SendError<()>> {
        let sender = if let Some(sender) = self.sender.as_ref() {
            sender
        } else {
            return Err(SendError(()));
        };

        sender
            .send(RendererCommand::RegisterStatic {
                entity,
                transform: transform.0,
                model_path: renderable.model_path.to_string(),
                receive_shadows: renderable.receive_shadows,
                cast_shadows: renderable.cast_shadows,
                can_move: renderable.can_move,
            })
            .map_err(|_| SendError(()))
    }

    pub fn unregister_static_renderable(&self, entity: Entity) -> Result<(), SendError<()>> {
        let sender = if let Some(sender) = self.sender.as_ref() {
            sender
        } else {
            return Err(SendError(()));
        };

        sender
            .send(RendererCommand::UnregisterStatic(entity))
            .map_err(|_| SendError(()))
    }

    pub fn register_point_light(
        &self,
        entity: Entity,
        transform: &InterpolatedTransform,
        component: &PointLightComponent,
    ) -> Result<(), SendError<()>> {
        let sender = if let Some(sender) = self.sender.as_ref() {
            sender
        } else {
            return Err(SendError(()));
        };

        sender
            .send(RendererCommand::RegisterPointLight {
                entity,
                transform: transform.0,
                intensity: component.intensity,
            })
            .map_err(|_| SendError(()))
    }

    pub fn unregister_point_light(&self, entity: Entity) -> Result<(), SendError<()>> {
        let sender = if let Some(sender) = self.sender.as_ref() {
            sender
        } else {
            return Err(SendError(()));
        };

        sender
            .send(RendererCommand::UnregisterPointLight(entity))
            .map_err(|_| SendError(()))
    }

    pub fn register_directional_light(
        &self,
        entity: Entity,
        transform: &InterpolatedTransform,
        component: &DirectionalLightComponent,
    ) -> Result<(), SendError<()>> {
        let sender = if let Some(sender) = self.sender.as_ref() {
            sender
        } else {
            return Err(SendError(()));
        };

        sender
            .send(RendererCommand::RegisterDirectionalLight {
                entity,
                transform: transform.0,
                intensity: component.intensity,
            })
            .map_err(|_| SendError(()))
    }

    pub fn unregister_directional_light(&self, entity: Entity) -> Result<(), SendError<()>> {
        let sender = if let Some(sender) = self.sender.as_ref() {
            sender
        } else {
            return Err(SendError(()));
        };

        sender
            .send(RendererCommand::UnregisterDirectionalLight(entity))
            .map_err(|_| SendError(()))
    }

    pub fn register_volume_renderable(
        &self,
        entity: Entity,
        transform: &InterpolatedTransform,
        renderable: &VolumeMeshInstance,
    ) -> Result<(), SendError<()>> {
        let sender = if let Some(sender) = self.sender.as_ref() {
            sender
        } else {
            return Err(SendError(()));
        };

        sender
            .send(RendererCommand::RegisterVolume {
                entity,
                transform: transform.0,
                min_threshold: renderable.threshold_min,
                transparent: renderable.transparent,
                texture_path: renderable.volume_texture_path.clone(),
                texture_lod: renderable.volume_texture_lod,
                material_path: renderable.material_path.clone(),
                render_as_cubes: renderable.render_as_cubes,
                ray_march_normals: renderable.ray_march_normals,
                slice_cut: renderable.slice_cut,
            })
            .map_err(|_| SendError(()))
    }

    pub fn unregister_volume_renderable(&self, entity: Entity) -> Result<(), SendError<()>> {
        let sender = if let Some(sender) = self.sender.as_ref() {
            sender
        } else {
            return Err(SendError(()));
        };

        sender
            .send(RendererCommand::UnregisterVolume(entity))
            .map_err(|_| SendError(()))
    }

    pub fn update_camera_transform(
        &self,
        camera_transform: Affine3A,
        fov: f32,
    ) -> Result<(), SendError<()>> {
        let sender = if let Some(sender) = self.sender.as_ref() {
            sender
        } else {
            return Err(SendError(()));
        };

        sender
            .send(RendererCommand::UpdateCameraTransform {
                camera_transform,
                fov,
            })
            .map_err(|_| SendError(()))
    }

    pub fn update_transform(
        &self,
        entity: Entity,
        transform: Affine3A,
    ) -> Result<(), SendError<()>> {
        let sender = if let Some(sender) = self.sender.as_ref() {
            sender
        } else {
            return Err(SendError(()));
        };

        sender
            .send(RendererCommand::UpdateTransform { entity, transform })
            .map_err(|_| SendError(()))
    }

    pub fn update_volume_renderable(
        &self,
        entity: Entity,
        renderable: &VolumeMeshInstance,
    ) -> Result<(), SendError<()>> {
        let sender = if let Some(sender) = self.sender.as_ref() {
            sender
        } else {
            return Err(SendError(()));
        };

        sender
            .send(RendererCommand::UpdateVolumeMeshData {
                entity,
                min_threshold: renderable.threshold_min,
                texture_path: renderable.volume_texture_path.clone(),
                texture_lod: renderable.volume_texture_lod,
                transparent: renderable.transparent,
                render_as_cubes: renderable.render_as_cubes,
                ray_march_normals: renderable.ray_march_normals,
                material_path: renderable.material_path.clone(),
                slice_cut: renderable.slice_cut,
            })
            .map_err(|_| SendError(()))
    }

    pub fn update_volume_renderer_options(
        &self,
        options: &VolumeRendererOptions,
    ) -> Result<(), SendError<()>> {
        let sender = if let Some(sender) = self.sender.as_ref() {
            sender
        } else {
            return Err(SendError(()));
        };

        sender
            .send(RendererCommand::UpdateVolumeRendererOptions(
                options.clone(),
            ))
            .map_err(|_| SendError(()))
    }

    pub fn update_ui_data(&self, snapshot: ImguiFrameSnapshot) -> Result<(), SendError<()>> {
        let sender = if let Some(sender) = self.sender.as_ref() {
            sender
        } else {
            return Err(SendError(()));
        };
        sender
            .send(RendererCommand::UpdateUIData(snapshot))
            .map_err(|_| SendError(()))
    }

    pub fn end_frame(&self) -> Result<(), SendError<()>> {
        let sender = if let Some(sender) = self.sender.as_ref() {
            sender
        } else {
            return Err(SendError(()));
        };

        let mut queued_guard = self.state.queued_frames_counter.lock().unwrap();
        *queued_guard += 1;
        sender
            .send(RendererCommand::EndFrame)
            .map_err(|_| SendError(()))
    }

    pub fn update_lightmap(&self, path: &str) -> Result<(), SendError<()>> {
        let sender = if let Some(sender) = self.sender.as_ref() {
            sender
        } else {
            return Err(SendError(()));
        };

        sender
            .send(RendererCommand::SetLightmap(path.to_string()))
            .map_err(|_| SendError(()))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn wait_until_available(&self, timeout: Duration) {
        let queued_guard = self.state.queued_frames_counter.lock().unwrap();
        let _ = self
            .state
            .cond_var
            .wait_timeout_while(queued_guard, timeout, |queued| *queued > 1)
            .unwrap();
    }

    #[cfg(target_arch = "wasm32")]
    pub fn wait_until_available(&self, _timeout: Duration) {}

    pub fn is_saturated(&self) -> bool {
        let queued_guard: crate::MutexGuard<u32> = self.state.queued_frames_counter.lock().unwrap();
        *queued_guard > 1
    }

    pub fn unblock_game_thread(&self) {
        self.state.cond_var.notify_all();
    }

    pub fn stop(&mut self) {
        log::trace!("Stopping renderer");
        self.sender = None;
        self.unblock_game_thread();
    }

    pub fn window_changed(&self, window_state: WindowState) {
        let sender = if let Some(sender) = self.sender.as_ref() {
            sender
        } else {
            return;
        };

        let result = sender.send(RendererCommand::WindowChanged(window_state));
        if let Result::Err(err) = result {
            panic!("Sending message to render thread failed {:?}", err);
        }
    }
}
