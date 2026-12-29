use std::sync::Arc;

use bevy_app::{App, Plugin, SpawnScene};
use bevy_ecs::component::Component;
use bevy_ecs::query::With;
use bevy_ecs::resource::Resource;
use bevy_ecs::system::{Commands, Query, Res, ResMut};
use bevy_input::ButtonInput;
use bevy_input::keyboard::KeyCode;
use bevy_math::{U8Vec4, Vec3A};
use bevy_transform::components::Transform;
use sourcerenderer_core::{Quaternion, Vec2, Vec3};
use sourcerenderer_engine::Engine;
use sourcerenderer_engine::graphics::*;

use sourcerenderer_engine::asset::{AssetManager, MeshRange};
use sourcerenderer_engine::math::BoundingBox;
use sourcerenderer_engine::renderer::{MeshAttributeFlags, PointLightComponent, StaticRenderableComponent};

use bytemuck::{box_bytes_of, Zeroable, Pod};

pub(crate) struct SpinningCubePlugin;

#[derive(Component)]
struct SpinningCube {}

#[derive(Clone, Copy, Debug, Zeroable, Pod)]
#[repr(C)]
pub struct SpinningCubeVertex {
    pub normal: Vec3A,
    pub tex_coord: Vec2,
    pub color: U8Vec4,
    pub _padding: u32,
}

impl Plugin for SpinningCubePlugin {
    fn build<'a>(&self, app: &'a mut App) {
        app.insert_resource(PlaceLightsState {
            was_space_down: false,
        });
        app.add_systems(SpawnScene, (place_lights, spin));

        {
            let asset_manager: &Arc<AssetManager> = Engine::get_asset_manager(app);

            let indices: [u32; 36] = [
                2, 1, 0, 0, 3, 2, // front
                4, 5, 6, 6, 7, 4, // back
                10, 9, 8, 8, 11, 10, // top
                12, 13, 14, 14, 15, 12, // bottom
                18, 17, 16, 16, 19, 18, // left
                20, 21, 22, 22, 23, 20, // right
            ];

            let mesh_attributes = MeshAttributeFlags::NORMAL | MeshAttributeFlags::UV;
            assert_eq!(std::mem::offset_of!(SpinningCubeVertex, normal), mesh_attributes.offset(MeshAttributeFlags::NORMAL));
            assert_eq!(std::mem::offset_of!(SpinningCubeVertex, tex_coord), mesh_attributes.offset(MeshAttributeFlags::UV));
            // Color isn't used right now to keep it compatible with my test GLTF. Doesn't impact the stride due to alignment.
            assert_eq!(std::mem::size_of::<SpinningCubeVertex>(), mesh_attributes.stride());

            let attributes = [
                // FRONT
                SpinningCubeVertex {
                    normal: Vec3A::new(0.0f32, 0.0f32, -1.0f32),
                    tex_coord: Vec2::new(0.0f32, 0.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                SpinningCubeVertex {
                    normal: Vec3A::new(1.0f32, 0.0f32, -1.0f32),
                    tex_coord: Vec2::new(1.0f32, 0.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                SpinningCubeVertex {
                    normal: Vec3A::new(0.0f32, 0.0f32, -1.0f32),
                    tex_coord: Vec2::new(1.0f32, 1.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                SpinningCubeVertex {
                    normal: Vec3A::new(0.0f32, 0.0f32, -1.0f32),
                    tex_coord: Vec2::new(0.0f32, 1.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                // BACK
                SpinningCubeVertex {
                    normal: Vec3A::new(0.0f32, 0.0f32, 1.0f32),
                    tex_coord: Vec2::new(1.0f32, 0.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                SpinningCubeVertex {
                    normal: Vec3A::new(0.0f32, 0.0f32, 1.0f32),
                    tex_coord: Vec2::new(0.0f32, 0.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                SpinningCubeVertex {
                    normal: Vec3A::new(0.0f32, 0.0f32, 1.0f32),
                    tex_coord: Vec2::new(0.0f32, 1.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                SpinningCubeVertex {
                    normal: Vec3A::new(0.0f32, 0.0f32, 1.0f32),
                    tex_coord: Vec2::new(1.0f32, 1.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                // TOP
                SpinningCubeVertex {
                    normal: Vec3A::new(0.0f32, 1.0f32, 0.0f32),
                    tex_coord: Vec2::new(1.0f32, 0.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                SpinningCubeVertex {
                    normal: Vec3A::new(0.0f32, 1.0f32, 0.0f32),
                    tex_coord: Vec2::new(0.0f32, 0.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                SpinningCubeVertex {
                    normal: Vec3A::new(0.0f32, 1.0f32, 0.0f32),
                    tex_coord: Vec2::new(0.0f32, 1.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                SpinningCubeVertex {
                    normal: Vec3A::new(0.0f32, 1.0f32, 0.0f32),
                    tex_coord: Vec2::new(1.0f32, 1.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                // BOTTOM
                SpinningCubeVertex {
                    normal: Vec3A::new(0.0f32, -1.0f32, 0.0f32),
                    tex_coord: Vec2::new(1.0f32, 0.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                SpinningCubeVertex {
                    normal: Vec3A::new(0.0f32, -1.0f32, 0.0f32),
                    tex_coord: Vec2::new(0.0f32, 0.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                SpinningCubeVertex {
                    normal: Vec3A::new(0.0f32, -1.0f32, 0.0f32),
                    tex_coord: Vec2::new(0.0f32, 1.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                SpinningCubeVertex {
                    normal: Vec3A::new(0.0f32, -1.0f32, 0.0f32),
                    tex_coord: Vec2::new(1.0f32, 1.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                // LEFT
                SpinningCubeVertex {
                    normal: Vec3A::new(-1.0f32, 0.0f32, 0.0f32),
                    tex_coord: Vec2::new(1.0f32, 0.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                SpinningCubeVertex {
                    normal: Vec3A::new(-1.0f32, 0.0f32, 0.0f32),
                    tex_coord: Vec2::new(0.0f32, 0.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                SpinningCubeVertex {
                    normal: Vec3A::new(-1.0f32, 0.0f32, 0.0f32),
                    tex_coord: Vec2::new(0.0f32, 1.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                SpinningCubeVertex {
                    normal: Vec3A::new(-1.0f32, 0.0f32, 0.0f32),
                    tex_coord: Vec2::new(1.0f32, 1.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                // RIGHT
                SpinningCubeVertex {
                    normal: Vec3A::new(1.0f32, 0.0f32, 0.0f32),
                    tex_coord: Vec2::new(1.0f32, 0.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                SpinningCubeVertex {
                    normal: Vec3A::new(1.0f32, 0.0f32, 0.0f32),
                    tex_coord: Vec2::new(0.0f32, 0.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                SpinningCubeVertex {
                    normal: Vec3A::new(1.0f32, 0.0f32, 0.0f32),
                    tex_coord: Vec2::new(0.0f32, 1.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
                SpinningCubeVertex {
                    normal: Vec3A::new(1.0f32, 0.0f32, 0.0f32),
                    tex_coord: Vec2::new(1.0f32, 1.0f32),
                    color: U8Vec4::new(u8::MAX, u8::MAX, u8::MAX, u8::MAX),
                    ..Zeroable::zeroed()
                },
            ];

            let positions = [
                // FRONT
                Vec3A::new(-1.0f32, -1.0f32, -1.0f32),
                Vec3A::new(1.0f32, -1.0f32, -1.0f32),
                Vec3A::new(1.0f32, 1.0f32, -1.0f32),
                Vec3A::new(-1.0f32, 1.0f32, -1.0f32),
                // BACK
                Vec3A::new(-1.0f32, -1.0f32, 1.0f32),
                Vec3A::new(1.0f32, -1.0f32, 1.0f32),
                Vec3A::new(1.0f32, 1.0f32, 1.0f32),
                Vec3A::new(-1.0f32, 1.0f32, 1.0f32),
                // TOP
                Vec3A::new(-1.0f32, 1.0f32, -1.0f32),
                Vec3A::new(1.0f32, 1.0f32, -1.0f32),
                Vec3A::new(1.0f32, 1.0f32, 1.0f32),
                Vec3A::new(-1.0f32, 1.0f32, 1.0f32),
                // BOTTOM
                Vec3A::new(-1.0f32, -1.0f32, -1.0f32),
                Vec3A::new(1.0f32, -1.0f32, -1.0f32),
                Vec3A::new(1.0f32, -1.0f32, 1.0f32),
                Vec3A::new(-1.0f32, -1.0f32, 1.0f32),
                // LEFT
                Vec3A::new(-1.0f32, -1.0f32, -1.0f32),
                Vec3A::new(-1.0f32, 1.0f32, -1.0f32),
                Vec3A::new(-1.0f32, 1.0f32, 1.0f32),
                Vec3A::new(-1.0f32, -1.0f32, 1.0f32),
                // RIGHT
                Vec3A::new(1.0f32, -1.0f32, -1.0f32),
                Vec3A::new(1.0f32, 1.0f32, -1.0f32),
                Vec3A::new(1.0f32, 1.0f32, 1.0f32),
                Vec3A::new(1.0f32, -1.0f32, 1.0f32),
            ];

            let attributes_box = attributes.to_vec().into_boxed_slice();
            let attributes_data = box_bytes_of(attributes_box);
            let positions_box = positions.to_vec().into_boxed_slice();
            let positions_data = box_bytes_of(positions_box);
            let indices_box = indices.to_vec().into_boxed_slice();
            let index_data = box_bytes_of(indices_box);
            let bounding_box =
                BoundingBox::new(Vec3::new(-1f32, -1f32, -1f32), Vec3::new(1f32, 1f32, 1f32));
            asset_manager.add_mesh_data(
                "cube_mesh",
                positions_data,
                attributes_data,
                attributes.len() as u32,
                mesh_attributes,
                index_data,
                vec![MeshRange {
                    start: 0,
                    count: indices.len() as u32,
                }]
                .into_boxed_slice(),
                Some(bounding_box),
            );

            let texture_info = TextureInfo {
                format: Format::RGBA8UNorm,
                width: 256,
                height: 256,
                depth: 1,
                mip_levels: 1,
                array_length: 1,
                samples: SampleCount::Samples1,
                supports_srgb: false,
                dimension: TextureDimension::Dim2D,
                usage: TextureUsage::SAMPLED | TextureUsage::INITIAL_COPY,
            };
            let mut data = Vec::<u8>::new();
            data.resize(256 * 256 * 4, 255u8);
            for (i, val) in data.iter_mut().enumerate() {
                if i % 4 == 0 {
                    *val = 0u8; // Set red to 0
                }
            }

            asset_manager.add_texture_data(
                "cube_texture_albedo",
                &texture_info,
                box_bytes_of(data.to_vec().into_boxed_slice()),
            );
            asset_manager.add_material_data("cube_material", "cube_texture_albedo", 0f32, 0f32);
            asset_manager.add_model_data("cube_model", "cube_mesh", &["cube_material"]);
        }

        app.world_mut().spawn((
            StaticRenderableComponent {
                receive_shadows: true,
                cast_shadows: true,
                can_move: true,
                model_path: "cube_model".to_owned(),
            },
            Transform::from_translation(Vec3::new(0f32, 0f32, 5f32)),
            SpinningCube {},
            /*RigidBodyComponent {
                body_type: RigidBodyType::Dynamic,
            },
            ColliderComponent::Box {
                width: 1f32,
                height: 1f32,
                depth: 1f32,
            },*/
        ));

        app.world_mut().spawn((
            Transform::from_translation(Vec3::new(0f32, -2f32, -5f32)),
            /*RigidBodyComponent {
                body_type: RigidBodyType::Static,
            },
            ColliderComponent::Box {
                width: 10f32,
                height: 0.1f32,
                depth: 10f32,
            },*/
        ));

        log::info!("Added spinning cube");
    }
}

fn spin(mut query: Query<&mut Transform, With<SpinningCube>>, delta_time: Res<bevy_time::Time>) {
    for mut transform in query.iter_mut() {
        transform.rotation *= Quaternion::from_axis_angle(
            Vec3::new(0.0f32, 1.0f32, 0.0f32),
            1.0f32 * delta_time.delta_secs(),
        );
    }
}

#[derive(Resource)]
pub struct PlaceLightsState {
    was_space_down: bool,
}

fn place_lights(
    input: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<PlaceLightsState>,
    query: Query<(&mut Transform,)>,
    mut commands: Commands,
) {
    if input.pressed(KeyCode::Space) {
        if !state.was_space_down {
            for (transform,) in query.iter() {
                commands.spawn((
                    Transform {
                        translation: transform.translation,
                        rotation: Quaternion::default(),
                        scale: Vec3::new(1f32, 1f32, 1f32),
                    },
                    PointLightComponent { intensity: 1.0f32 },
                ));
            }
        }
        state.was_space_down = true;
    } else {
        state.was_space_down = false;
    }
}
