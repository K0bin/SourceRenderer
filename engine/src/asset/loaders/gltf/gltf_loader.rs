use std::alloc::{Layout, alloc_zeroed};
use std::io::{Cursor, SeekFrom};
use std::ptr::NonNull;
use std::sync::Arc;

use bevy_math::{EulerRot, I16Vec2, I16Vec3, I16Vec4, I8Vec2, I8Vec3, I8Vec4, Quat, U16Vec2, U16Vec3, U16Vec4, U8Vec2, U8Vec3, U8Vec4, Vec3A};
use bevy_tasks::futures_lite::AsyncReadExt;
use bevy_transform::components::Transform;
use bytemuck::{box_bytes_of, BoxBytes, cast_slice, NoUninit, cast_slice_mut};
use futures_lite::AsyncSeekExt;
use gltf::buffer::{Source, View};
use gltf::material::AlphaMode;
use gltf::texture::WrappingMode;
use gltf::{Accessor, Gltf, Material, Node, Primitive, Scene, Semantic};
use gltf::accessor::Dimensions;
use gltf::json::accessor::ComponentType;
use io_util::RawDataReadAsync;
use sourcerenderer_core::{Matrix4, Vec2, Vec3, Vec4};
use crate::asset::asset_manager::AssetFile;
use crate::asset::loaded_level::{LevelData, LoadedEntityParent};
use crate::asset::{
    AssetData, AssetLoadPriority, AssetLoader, AssetLoaderProgress, AssetManager, AssetType,
    FixedByteSizeCache, MeshData, MeshRange, ModelData,
};
use crate::math::BoundingBox;
use crate::renderer::{DirectionalLightComponent, PointLightComponent, StaticRenderableComponent};
use crate::renderer::asset::MeshAttributeFlags;

const FILE_PAGE_SIZE: usize = 16_384;
const READ_AHEAD_PAGE_COUNT: usize = 16;
const CACHE_PAGE_COUNT: usize = 128;

type FilePageKey = (String, usize);

pub struct GltfLoader {}

impl GltfLoader {
    pub fn new() -> Self {
        Self {}
    }

    async fn visit_node(
        node: &Node<'_>,
        world: &mut LevelData,
        asset_mgr: &Arc<AssetManager>,
        parent_entity: Option<usize>,
        gltf_file_path: &str,
        buffer_cache: &mut FixedByteSizeCache<FilePageKey, Box<[u8]>>,
    ) {
        let (translation, rotation, scale) = match node.transform() {
            gltf::scene::Transform::Matrix {
                matrix: columns_data,
            } => {
                let mat = Matrix4::from_cols_array_2d(&columns_data);
                let (scale, rotation, translation) = mat.to_scale_rotation_translation();
                let (rotation_axis, rotation_angle) = rotation.to_axis_angle();
                (translation, Vec4::new(rotation_axis.x, rotation_axis.y, rotation_axis.z, rotation_angle), scale)
            }
            gltf::scene::Transform::Decomposed {
                translation,
                rotation,
                scale,
            } => (
                Vec3::new(translation[0], translation[1], translation[2]),
                Vec4::new(rotation[0], rotation[1], rotation[2], rotation[3]),
                Vec3::new(scale[0], scale[1], scale[2]),
            ),
        };

        let fixed_position = fixup_vec(translation);
        let fixed_rotation = Vec4::new(rotation.x, rotation.y, rotation.z, rotation.w);
        let rot_quat = Quat::from_vec4(fixed_rotation).normalize();
        let euler_angles = rot_quat.to_euler(EulerRot::XYZ);
        let rot_quat = Quat::from_euler(
            EulerRot::XYZ,
            euler_angles.0,
            -euler_angles.1,
            -euler_angles.2,
        );
        let entity = world.push_entity(3);
        world.push_component(
            entity,
            Transform {
                translation: fixed_position,
                scale,
                rotation: rot_quat,
            },
        );
        if let Some(parent) = parent_entity {
            world.push_component(entity, LoadedEntityParent(parent));
        }

        if let Some(mesh) = node.mesh() {
            let model_name = node
                .name()
                .map_or_else(|| node.index().to_string(), |name| name.to_string());
            let mut mesh_path = gltf_file_path.to_string();
            mesh_path += "/mesh/";
            mesh_path += &model_name;

            let mut attribute_flags = MeshAttributeFlags::empty();
            let primitive0 = mesh.primitives().next().unwrap();
            for (semantic, _accessor) in primitive0.attributes() {
                if let Some(mesh_attribute) = semantic_to_mesh_attribute(&semantic) {
                    if mesh_attribute.intersects(MeshAttributeFlags::UV2 | MeshAttributeFlags::TANGENTS) {
                        log::warn!("Unimplemented semantic: {:?}", semantic);
                    } else {
                        attribute_flags |= mesh_attribute;
                    }
                } else {
                    log::warn!("Mesh contains unsupported semantic: {:?}", semantic);
                }
            }
            assert!(!attribute_flags.is_empty());

            let mut total_vertex_count = 0usize;
            for primitive in mesh.primitives() {
                total_vertex_count += primitive.get(&Semantic::Positions).unwrap().count();
            }
            let attributes_stride = attribute_flags.stride();
            let attributes_size = attributes_stride * total_vertex_count;

            let layout = Layout::from_size_align(attributes_size, attribute_flags.alignment()).expect("Invalid attributes allocation layout");
            let mut attributes_data = unsafe {
                BoxBytes::from_raw_parts(NonNull::new(alloc_zeroed(layout)).unwrap(), layout)
            };

            let mut indices = Vec::<u32>::new();
            let mut positions = Vec::<Vec3A>::new();
            let mut parts = Vec::<MeshRange>::with_capacity(mesh.primitives().len());
            let mut bounding_box = Option::<BoundingBox>::None;
            let mut materials = Vec::<String>::new();
            for primitive in mesh.primitives() {
                let mut primitive_attribute_flags = MeshAttributeFlags::empty();
                for (semantic, _accessor) in primitive0.attributes() {
                    let Some(mut flag) = semantic_to_mesh_attribute(&semantic) else { continue };
                    flag &= !(MeshAttributeFlags::UV2 | MeshAttributeFlags::TANGENTS); // unimplemented
                    primitive_attribute_flags |= flag;
                }
                debug_assert_eq!(attribute_flags, primitive_attribute_flags);

                let positions_start = positions.len();
                let part_start = indices.len();
                GltfLoader::load_primitive(
                    &model_name,
                    &primitive,
                    asset_mgr,
                    &mut positions,
                    attribute_flags,
                    &mut attributes_data[positions_start * attributes_stride ..],
                    attributes_stride,
                    &mut indices,
                    gltf_file_path,
                    buffer_cache,
                )
                .await;
                let material_path =
                    GltfLoader::load_material(&primitive.material(), asset_mgr, gltf_file_path);
                materials.push(material_path);
                let primitive_bounding_box = primitive.bounding_box();
                if let Some(bounding_box) = &mut bounding_box {
                    bounding_box.min.x =
                        f32::min(bounding_box.min.x, primitive_bounding_box.min[0]);
                    bounding_box.min.y =
                        f32::min(bounding_box.min.y, primitive_bounding_box.min[1]);
                    bounding_box.min.z =
                        f32::min(bounding_box.min.z, primitive_bounding_box.min[2]);
                    bounding_box.max.x =
                        f32::max(bounding_box.max.x, primitive_bounding_box.max[0]);
                    bounding_box.max.y =
                        f32::max(bounding_box.max.y, primitive_bounding_box.max[1]);
                    bounding_box.max.z =
                        f32::max(bounding_box.max.z, primitive_bounding_box.max[2]);
                } else {
                    bounding_box = Some(BoundingBox::new(
                        Vec3::new(
                            primitive_bounding_box.min[0],
                            primitive_bounding_box.min[1],
                            primitive_bounding_box.min[2],
                        ),
                        Vec3::new(
                            primitive_bounding_box.max[0],
                            primitive_bounding_box.max[1],
                            primitive_bounding_box.max[2],
                        ),
                    ));
                }
                let range = MeshRange {
                    start: part_start as u32,
                    count: (indices.len() - part_start) as u32,
                };
                parts.push(range);
            }
            indices.reverse();
            for part in &mut parts {
                part.start = indices.len() as u32 - part.start - part.count;
            }

            let vertices_count = positions.len();
            let positions_data = box_bytes_of(positions.into_boxed_slice());
            let indices_data = box_bytes_of(indices.into_boxed_slice());

            if let Some(bounding_box) = bounding_box.as_mut() {
                // Right hand -> left hand coordinate system conversion
                let bb_min_x = bounding_box.min.x;
                bounding_box.min.x = -bounding_box.max.x;
                bounding_box.max.x = -bb_min_x;
            }

            if !asset_mgr.asset_requested(&mesh_path) {
                asset_mgr.add_asset_data(
                    &mesh_path,
                    AssetData::Mesh(MeshData {
                        indices: indices_data,
                        vertex_positions: positions_data,
                        vertex_attributes: attributes_data,
                        attribute_flags,
                        bounding_box,
                        parts: parts.into_boxed_slice(),
                        vertex_count: vertices_count as u32,
                    }),
                    AssetLoadPriority::Normal,
                );
            }

            let mut model_path = gltf_file_path.to_string();
            model_path += "/model/";
            model_path += &model_name;
            if !asset_mgr.asset_requested(&model_path) {
                asset_mgr.add_asset_data(
                    &model_path,
                    AssetData::Model(ModelData {
                        mesh_path: mesh_path.clone(),
                        material_paths: materials,
                    }),
                    AssetLoadPriority::Normal,
                );
            }

            world.push_component(
                entity,
                StaticRenderableComponent {
                    model_path,
                    receive_shadows: true,
                    cast_shadows: true,
                    can_move: false,
                },
            );
        };

        if node.skin().is_some() {
            log::warn!(
                "WARNING: skins are not supported. Node name: {:?}",
                node.name()
            );
        }
        if node.camera().is_some() {
            log::warn!(
                "WARNING: cameras are not supported. Node name: {:?}",
                node.name()
            );
        }
        if node.weights().is_some() {
            log::warn!(
                "WARNING: weights are not supported. Node name: {:?}",
                node.name()
            );
        }

        if let Some(light) = node.light() {
            {
                let transform: &mut Transform = world.get_component_mut(entity).unwrap();
                let mut coords = Vec4::from(transform.rotation);
                coords.z = -coords.z;
                transform.rotation = Quat::from_vec4(coords).normalize();
            }
            match light.kind() {
                gltf::khr_lights_punctual::Kind::Directional => {
                    world.push_component(
                        entity,
                        DirectionalLightComponent {
                            intensity: light.intensity() * 685f32, // Blender exports as W/m2, we need lux
                        },
                    );
                }
                gltf::khr_lights_punctual::Kind::Point => {
                    world.push_component(
                        entity,
                        PointLightComponent {
                            intensity: light.intensity(),
                        },
                    );
                }
                gltf::khr_lights_punctual::Kind::Spot { .. } => todo!(),
            }
        }

        for child in node.children() {
            Box::pin(GltfLoader::visit_node(
                &child,
                world,
                asset_mgr,
                Some(entity),
                gltf_file_path,
                buffer_cache,
            ))
            .await;
        }
    }

    async fn load_scene(
        scene: &Scene<'_>,
        asset_mgr: &Arc<AssetManager>,
        gltf_file_name: &str,
    ) -> LevelData {
        let mut world: LevelData = LevelData::new(4096, 64);
        assert!(CACHE_PAGE_COUNT >= (READ_AHEAD_PAGE_COUNT + 1));
        let mut buffer_cache =
            FixedByteSizeCache::<FilePageKey, Box<[u8]>>::new(CACHE_PAGE_COUNT * FILE_PAGE_SIZE);
        let nodes = scene.nodes();
        for node in nodes {
            GltfLoader::visit_node(
                &node,
                &mut world,
                asset_mgr,
                None,
                gltf_file_name,
                &mut buffer_cache,
            )
            .await;
        }
        world
    }

    async fn load_primitive<'a>(
        _model_name: &'a str,
        primitive: &'a Primitive<'a>,
        asset_mgr: &'a Arc<AssetManager>,
        output_positions: &'a mut Vec<Vec3A>,
        attribute_flags: MeshAttributeFlags,
        output_attributes: &mut [u8],
        output_attributes_stride: usize,
        indices: &'a mut Vec<u32>,
        gltf_file_path: &'a str,
        buffer_cache: &'a mut FixedByteSizeCache<FilePageKey, Box<[u8]>>,
    ) {
        fn build_uri<'a>(
            gltf_file_path: &'a str,
            gltf_base_folder_path: &str,
            src: Source<'_>,
            range: Option<(usize, usize)>,
        ) -> (String, usize) {
            match src {
                Source::Bin => {
                    if let Some((offset, length)) = range {
                        (
                            format!("{}/buffer/{}-{}", gltf_file_path, offset, length),
                            0,
                        )
                    } else {
                        (
                            format!("{}/buffer/", gltf_file_path),
                            range.map(|(offset, _)| offset).unwrap_or(0),
                        )
                    }
                }
                Source::Uri(gltf_uri) => {
                    (
                        format!("{}/{}", &gltf_base_folder_path, &gltf_uri),
                        range.map(|(offset, _)| offset).unwrap_or(0),
                    )
                }
            }
        }

        fn value_size(dimensions: Dimensions, component_type: ComponentType) -> usize {
            let components = match dimensions {
                Dimensions::Scalar => 1,
                Dimensions::Vec2 => 2,
                Dimensions::Vec3 => 3,
                Dimensions::Vec4 => 4,
                Dimensions::Mat2 => 4,
                Dimensions::Mat3 => 9,
                Dimensions::Mat4 => 16,
            };
            let bytes_per_component = match component_type {
                ComponentType::I8 => 1,
                ComponentType::U8 => 1,
                ComponentType::I16 => 2,
                ComponentType::U16 => 2,
                ComponentType::U32 => 4,
                ComponentType::F32 => 4,
            };
            components * bytes_per_component
        }

        async fn load_accessor<'a, T : NoUninit, F : Fn(&[u8], Dimensions, ComponentType) -> T> (
            gltf_file_path: &str,
            gltf_base_folder_path: &str,
            asset_mgr: &Arc<AssetManager>,
            buffer_cache: &'a mut FixedByteSizeCache<FilePageKey, Box<[u8]>>,
            accessor: Accessor<'a>,
            output: &mut [u8],
            output_stride: usize,
            transform: F
        ) {
            assert!(accessor.sparse().is_none());
            let view = accessor.view().unwrap();
            let data = load_data(
                gltf_file_path,
                gltf_base_folder_path,
                asset_mgr,
                buffer_cache,
                &view,
            ).await;

            let size = value_size(accessor.dimensions(), accessor.data_type());
            let stride = view.stride().unwrap_or(size);

            for i in 0..accessor.count() {
                let offset = accessor.offset() + (i * stride);
                let final_data = [transform(&data[offset..(offset + size.min(stride))], accessor.dimensions(), accessor.data_type())];
                let src_slice: &[u8] = cast_slice(&final_data);
                let dst_offset = i * output_stride;
                let dst = &mut output[dst_offset .. dst_offset + std::mem::size_of::<T>()];
                dst.copy_from_slice(src_slice);
            }
        }

        async fn load_data<'a>(
            gltf_file_path: &str,
            gltf_base_folder_path: &str,
            asset_mgr: &Arc<AssetManager>,
            buffer_cache: &'a mut FixedByteSizeCache<FilePageKey, Box<[u8]>>,
            view: &View<'_>,
        ) -> Box<[u8]> {
            let first_page = view.offset() / FILE_PAGE_SIZE;
            let last_page = (view.offset() + view.length()) / FILE_PAGE_SIZE;
            let offset_in_first_page = view.offset() - first_page * FILE_PAGE_SIZE;

            let mut data = Vec::with_capacity(view.length());
            unsafe {
                data.set_len(view.length());
            };

            for file_page_index in first_page..=last_page {
                let relative_page_index = file_page_index - first_page;
                let (buffer_uri, _) =
                    build_uri(gltf_file_path, gltf_base_folder_path, view.buffer().source(), None);
                let key = (buffer_uri, file_page_index);

                if !buffer_cache.contains_key(&key) {
                    let read_size = FILE_PAGE_SIZE * (READ_AHEAD_PAGE_COUNT + 1);
                    let (page_uri, offset) = build_uri(
                        gltf_file_path,
                        gltf_base_folder_path,
                        view.buffer().source(),
                        Some((file_page_index * FILE_PAGE_SIZE, read_size)),
                    );

                    let mut file = asset_mgr
                        .load_file(&page_uri)
                        .await
                        .expect("Failed to load buffer");
                    file.seek(SeekFrom::Start(offset as u64)).await.unwrap();
                    let cache_data = file.read_data_padded(read_size).await.unwrap();
                    let mut cache_data_vec = cache_data.into_vec();
                    for i in (0..(read_size / FILE_PAGE_SIZE)).rev() {
                        let file_page_index = file_page_index + i;
                        let start_in_cache = i * FILE_PAGE_SIZE;
                        let end_in_cache = start_in_cache + FILE_PAGE_SIZE;
                        assert_eq!(end_in_cache, cache_data_vec.len());
                        let page_data = cache_data_vec.split_off(start_in_cache);
                        buffer_cache
                            .insert(
                                (key.0.clone(), file_page_index),
                                page_data.into_boxed_slice(),
                            )
                            .unwrap();
                    }
                }

                if let Some(page) = buffer_cache.get(&key) {
                    let src_start: usize;
                    let dst_start: usize;
                    if relative_page_index == 0 {
                        src_start = offset_in_first_page;
                        dst_start = 0;
                    } else {
                        src_start = 0;
                        dst_start = relative_page_index * FILE_PAGE_SIZE - offset_in_first_page;
                    };
                    let len = (page.len() - src_start).min(data.len() - dst_start);
                    let src_end = src_start + len;
                    let dst_end = dst_start + len;

                    data[dst_start..dst_end].copy_from_slice(&page[src_start..src_end]);
                }
            }

            data.into_boxed_slice()
        }

        let index_base = output_positions.len() as u32;
        let gltf_base_folder_path = if let Some(last_slash) = gltf_file_path.rfind('/') {
            &gltf_file_path[..last_slash]
        } else {
            gltf_file_path
        };

        let positions_accessor = primitive.get(&Semantic::Positions).unwrap();
        let vertices_count = positions_accessor.count();
        let old_positions_len = output_positions.len();
        output_positions.resize(old_positions_len + vertices_count, Vec3A::new(0.0, 0.0, 0.0));
        let primitive_positions_u8: &mut [u8] = cast_slice_mut(&mut output_positions[old_positions_len .. old_positions_len + vertices_count]);
        load_accessor(
            gltf_file_path,
            gltf_base_folder_path,
            asset_mgr,
            buffer_cache,
            positions_accessor,
            primitive_positions_u8,
            std::mem::size_of::<Vec3A>(),
            |a, dimensions, component_type| {
                assert_eq!(component_type, ComponentType::F32);
                assert!(dimensions == Dimensions::Vec3 || dimensions == Dimensions::Vec4);
                let vec: Vec3 = *bytemuck::from_bytes(a);
                fixup_vec(vec)
            },
        ).await;

        if let Some(accessor) = primitive.get(&Semantic::Normals) {
            let output_attributes_normals = &mut output_attributes[attribute_flags.offset(MeshAttributeFlags::NORMAL)..];
            load_accessor(
                gltf_file_path,
                gltf_base_folder_path,
                asset_mgr,
                buffer_cache,
                accessor,
                output_attributes_normals,
                output_attributes_stride,
                |a, dimensions, component_type| {
                    assert_eq!(component_type, ComponentType::F32);
                    assert!(dimensions == Dimensions::Vec3 || dimensions == Dimensions::Vec4);
                    let vec: Vec3 = *bytemuck::from_bytes(a);
                    fixup_vec(vec).normalize()
                },
            ).await;
        }

        if let Some(accessor) = primitive.get(&Semantic::TexCoords(0)) {
            let output_attributes_uvs = &mut output_attributes[attribute_flags.offset(MeshAttributeFlags::UV)..];
            load_accessor(
                gltf_file_path,
                gltf_base_folder_path,
                asset_mgr,
                buffer_cache,
                accessor,
                output_attributes_uvs,
                output_attributes_stride,
                |a, dimensions, component_type| {
                    assert_eq!(dimensions, Dimensions::Vec2);
                    if component_type == ComponentType::F32 {
                        *bytemuck::from_bytes(a)
                    } else if component_type == ComponentType::U8 {
                        let vec: U8Vec2 = *bytemuck::from_bytes(a);
                        let max = u8::MAX as f32;
                        Vec2::new(vec.x as f32 / max, vec.y as f32 / max)
                    } else if component_type == ComponentType::I8 {
                        let vec: I8Vec2 = *bytemuck::from_bytes(a);
                        let max = i8::MAX as f32;
                        Vec2::new(vec.x as f32 / max, vec.y as f32 / max)
                    } else if component_type == ComponentType::U16 {
                        let vec: U16Vec2 = *bytemuck::from_bytes(a);
                        let max = u16::MAX as f32;
                        Vec2::new(vec.x as f32 / max, vec.y as f32 / max)
                    } else if component_type == ComponentType::I16 {
                        let vec: I16Vec2 = *bytemuck::from_bytes(a);
                        let max = i16::MAX as f32;
                        Vec2::new(vec.x as f32 / max, vec.y as f32 / max)
                    } else {
                        panic!("Unsupported component type")
                    }
                },
            ).await;
        }

        if let Some(accessor) = primitive.get(&Semantic::Colors(0)) {
            let output_attributes_colors = &mut output_attributes[attribute_flags.offset(MeshAttributeFlags::COLOR)..];
            load_accessor(
                gltf_file_path,
                gltf_base_folder_path,
                asset_mgr,
                buffer_cache,
                accessor,
                output_attributes_colors,
                output_attributes_stride,
                |a, dimensions, component_type| {
                    assert!(dimensions == Dimensions::Vec3 || dimensions == Dimensions::Vec4);

                    if component_type != ComponentType::U8 {
                        log::warn!("Color component type isn't u8, doing bad conversion");
                    }

                    if component_type == ComponentType::F32 {
                        let f_vec: Vec4 = if dimensions == Dimensions::Vec3 {
                            let vec3: Vec3 = *bytemuck::from_bytes(a);
                            Vec4::new(vec3.x, vec3.y, vec3.z, 1.0)
                        } else {
                            *bytemuck::from_bytes(a)
                        };

                        let max_component = f_vec.x.max(f_vec.y).max(f_vec.z).max(f_vec.w);
                        let max = u8::MAX as f32;
                        assert!(f_vec.x >= 0.0);
                        assert!(f_vec.y >= 0.0);
                        assert!(f_vec.z >= 0.0);
                        assert!(f_vec.w >= 0.0);
                        U8Vec4::new(
                            ((f_vec.x / max_component) * max) as u8,
                            ((f_vec.y / max_component) * max) as u8,
                            ((f_vec.z / max_component) * max) as u8,
                            ((f_vec.w / max_component) * max) as u8,
                        )
                    } else if component_type == ComponentType::U8 {
                        let max = u8::MAX;
                        let vec: U8Vec4 = if dimensions == Dimensions::Vec3 {
                            let vec3: U8Vec3 = *bytemuck::from_bytes(a);
                            U8Vec4::new(vec3.x, vec3.y, vec3.z, max)
                        } else {
                            *bytemuck::from_bytes(a)
                        };
                        U8Vec4::new(vec.x, vec.y, vec.z, vec.w)
                    } else if component_type == ComponentType::I8 {
                        let vec: I8Vec4 = if dimensions == Dimensions::Vec3 {
                            let vec3: I8Vec3 = *bytemuck::from_bytes(a);
                            I8Vec4::new(vec3.x, vec3.y, vec3.z, i8::MAX)
                        } else {
                            *bytemuck::from_bytes(a)
                        };
                        assert!(vec.x >= 0);
                        assert!(vec.y >= 0);
                        assert!(vec.z >= 0);
                        assert!(vec.w >= 0);
                        let mut f_vec = Vec4::new(vec.x as f32, vec.y as f32, vec.z as f32, vec.w as f32);
                        let i8_max_f = i8::MAX as f32;
                        f_vec = Vec4::new(f_vec.x / i8_max_f, f_vec.y / i8_max_f, f_vec.z / i8_max_f, f_vec.w / i8_max_f);
                        let u_max = u8::MAX as f32;
                        U8Vec4::new((f_vec.x * u_max) as u8, (f_vec.y * u_max) as u8, (f_vec.z * u_max) as u8, (f_vec.w * u_max) as u8)
                    } else if component_type == ComponentType::U16 {
                        let vec: U16Vec4 = if dimensions == Dimensions::Vec3 {
                            let vec3: U16Vec3 = *bytemuck::from_bytes(a);
                            U16Vec4::new(vec3.x, vec3.y, vec3.z, u16::MAX)
                        } else {
                            *bytemuck::from_bytes(a)
                        };
                        let mut f_vec = Vec4::new(vec.x as f32, vec.y as f32, vec.z as f32, vec.w as f32);
                        let u16_max_f = i8::MAX as f32;
                        f_vec = Vec4::new(f_vec.x / u16_max_f, f_vec.y / u16_max_f, f_vec.z / u16_max_f, f_vec.w / u16_max_f);
                        let u_max = u8::MAX as f32;
                        U8Vec4::new((f_vec.x * u_max) as u8, (f_vec.y * u_max) as u8, (f_vec.z * u_max) as u8, (f_vec.w * u_max) as u8)
                    } else if component_type == ComponentType::I8 {
                        let vec: I16Vec4 = if dimensions == Dimensions::Vec3 {
                            let vec3: I16Vec3 = *bytemuck::from_bytes(a);
                            I16Vec4::new(vec3.x, vec3.y, vec3.z, i16::MAX)
                        } else {
                            *bytemuck::from_bytes(a)
                        };
                        assert!(vec.x >= 0);
                        assert!(vec.y >= 0);
                        assert!(vec.z >= 0);
                        assert!(vec.w >= 0);
                        let mut f_vec = Vec4::new(vec.x as f32, vec.y as f32, vec.z as f32, vec.w as f32);
                        let i16_max_f = i16::MAX as f32;
                        f_vec = Vec4::new(f_vec.x / i16_max_f, f_vec.y / i16_max_f, f_vec.z / i16_max_f, f_vec.w / i16_max_f);
                        let u_max = u8::MAX as f32;
                        U8Vec4::new((f_vec.x * u_max) as u8, (f_vec.y * u_max) as u8, (f_vec.z * u_max) as u8, (f_vec.w * u_max) as u8)
                    } else {
                        panic!("Unsupported color component type")
                    }
                },
            ).await;
        }

        if let Some(indices_accessor) = primitive.indices() {
            let indices_count = indices_accessor.count();
            let old_indices_len = indices.len();
            indices.resize(old_indices_len + indices_count, 0u32);
            let primitive_indices_u8: &mut [u8] = cast_slice_mut(&mut indices[old_indices_len .. old_indices_len + indices_count]);

            load_accessor(
                gltf_file_path,
                gltf_base_folder_path,
                asset_mgr,
                buffer_cache,
                indices_accessor,
                primitive_indices_u8,
                std::mem::size_of::<u32>(),
                |a, dimensions, component_type| {
                    assert_eq!(dimensions, Dimensions::Scalar);
                    let relative_index: u32 = if component_type == ComponentType::U8 {
                        let index: u8 = *bytemuck::from_bytes(a);
                        index as u32
                    } else if component_type == ComponentType::U16 {
                        let index: u16 = *bytemuck::from_bytes(a);
                        index as u32
                    } else if component_type == ComponentType::I8 {
                        let index: i8 = *bytemuck::from_bytes(a);
                        assert!(index >= 0);
                        index as u32
                    } else if component_type == ComponentType::I16 {
                        let index: i16 = *bytemuck::from_bytes(a);
                        assert!(index >= 0);
                        index as u32
                    } else {
                        panic!("Unsupported index component type")
                    };
                    relative_index + index_base
                },
            ).await;
        }
    }

    fn load_material(
        material: &Material,
        asset_mgr: &Arc<AssetManager>,
        gltf_file_path: &str,
    ) -> String {
        let gltf_base_folder_path = if let Some(last_slash) = gltf_file_path.rfind('/') {
            &gltf_file_path[..last_slash]
        } else {
            gltf_file_path
        };
        let material_path = format!(
            "{}/material/{}",
            gltf_file_path.to_string(),
            material
                .index()
                .map_or_else(|| "default".to_string(), |index| index.to_string())
        );

        if asset_mgr.asset_requested(&material_path) {
            return material_path;
        }

        let pbr = material.pbr_metallic_roughness();
        if material.double_sided() {
            //log::warn!("Double sided materials are not supported, material path: {}", material_path);
        }
        if material.alpha_mode() != AlphaMode::Opaque {
            //log::warn!("Unsupported alpha mode, alpha mode: {:?}, material path: {}", material.alpha_mode(), material_path);
        }

        let albedo_info = pbr.base_color_texture();
        let albedo_path = albedo_info
            .and_then(|albedo| {
                if albedo.tex_coord() == 0 {
                    Some(albedo)
                } else {
                    log::warn!("Found non zero texcoord for texture: {}", &material_path);
                    None
                }
            })
            .map(|albedo| {
                if albedo.texture().sampler().wrap_s() != WrappingMode::Repeat
                    || albedo.texture().sampler().wrap_t() != WrappingMode::Repeat
                {
                    log::warn!(
                        "Texture uses non-repeat wrap mode: s: {:?}, t: {:?}",
                        albedo.texture().sampler().wrap_s(),
                        albedo.texture().sampler().wrap_t()
                    );
                }
                let albedo_source = albedo.texture().source().source();
                match albedo_source {
                    gltf::image::Source::View { view, mime_type } => {
                        let mime_parts: Vec<&str> = mime_type.split('/').collect();
                        let file_type = mime_parts[1].to_lowercase();
                        format!(
                            "{}/texture/{}-{}.{}",
                            gltf_file_path,
                            view.offset(),
                            view.length(),
                            &file_type
                        )
                    }
                    gltf::image::Source::Uri {
                        uri,
                        mime_type: _mime_type,
                    } => {
                        format!("{}/{}", &gltf_base_folder_path, &uri)
                    }
                }
            });

        if let Some(albedo_path) = albedo_path {
            asset_mgr.request_asset(&albedo_path, AssetType::Texture, AssetLoadPriority::Low);
            asset_mgr.add_material_data(
                &material_path,
                &albedo_path,
                pbr.roughness_factor(),
                pbr.metallic_factor(),
            );
        } else {
            let color = pbr.base_color_factor();
            asset_mgr.add_material_data_color(
                &material_path,
                Vec4::new(color[0], color[1], color[2], color[3]),
                pbr.roughness_factor(),
                pbr.metallic_factor(),
            );
        }
        material_path
    }
}

impl AssetLoader for GltfLoader {
    fn matches(&self, file: &mut AssetFile) -> bool {
        (file.path().contains("gltf") || file.path().contains("glb"))
            && file.path().contains("/scene/")
    }

    async fn load(
        &self,
        mut file: AssetFile,
        manager: &Arc<AssetManager>,
        priority: AssetLoadPriority,
        progress: &Arc<AssetLoaderProgress>,
    ) -> Result<(), ()> {
        let mut data: Vec<u8> = Vec::new();
        let path = file.path().to_string();
        file.read_to_end(&mut data).await.map_err(|_| ())?;
        let cursor = Cursor::new(data);
        let gltf = Gltf::from_reader(cursor).unwrap();
        const PUNCTUAL_LIGHT_EXTENSION: &'static str = "KHR_lights_punctual";
        for extension in gltf.extensions_required() {
            if extension != PUNCTUAL_LIGHT_EXTENSION {
                log::warn!("GLTF file requires unsupported extension: {}", extension)
            }
        }
        for extension in gltf.extensions_used() {
            if extension != PUNCTUAL_LIGHT_EXTENSION {
                log::warn!("GLTF file uses unsupported extension: {}", extension)
            }
        }

        let scene_prefix = "/scene/";
        let scene_name_start_opt = path.find(scene_prefix);
        if scene_name_start_opt.is_none() {
            return Ok(());
        }
        let scene_name_start = scene_name_start_opt.unwrap();
        let gltf_name = &path[0..scene_name_start];

        for scene in gltf.scenes() {
            let scene_name_or_fallback: String;
            if let Some(scene_name) = scene.name() {
                scene_name_or_fallback = format!("{}/scene/{}", gltf_name, scene_name);
            } else if gltf.scenes().len() > 1 || scene_name_start + scene_prefix.len() < path.len()
            {
                scene_name_or_fallback = format!("{}/scene/{}", gltf_name, scene.index());
            } else {
                scene_name_or_fallback = format!("{}/scene/", gltf_name);
            }

            if &path == &scene_name_or_fallback {
                let world = GltfLoader::load_scene(&scene, manager, gltf_name).await;
                manager.add_asset_data_with_progress(
                    &scene_name_or_fallback,
                    AssetData::Level(world),
                    Some(progress),
                    priority,
                );
            }
        }
        Ok(())
    }
}

// glTF uses a right-handed coordinate system. glTF defines +Y as up, +Z as forward, and -X as right; the front of a glTF asset faces +Z.
// We use a left-handed coordinate system with +Y as up, +Z as forward and +X as right. => flip X
#[inline(always)]
fn fixup_vec(vec: Vec3) -> Vec3 {
    let mut new_vec = vec.clone();
    new_vec.x = -new_vec.x;
    return new_vec;
}

fn semantic_to_mesh_attribute(semantic: &Semantic) -> Option<MeshAttributeFlags> {
    match semantic {
        Semantic::Positions => None,
        Semantic::TexCoords(0) => Some(MeshAttributeFlags::UV),
        Semantic::TexCoords(1) => Some(MeshAttributeFlags::UV2),
        Semantic::Normals => Some(MeshAttributeFlags::NORMAL),
        Semantic::Tangents => Some(MeshAttributeFlags::TANGENTS),
        Semantic::Colors(0) => Some(MeshAttributeFlags::COLOR),
        _ => None,
    }
}
