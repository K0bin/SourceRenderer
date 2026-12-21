use std::any::{
    Any,
    TypeId,
};
use std::marker::PhantomPinned;
use std::mem::MaybeUninit;
use std::ops::Deref;
use std::pin::Pin;

use crate::renderer::{
    DirectionalLightComponent,
    PointLightComponent,
    StaticRenderableComponent,
};
use bevy_ecs::entity::Entity;
use bevy_ecs::prelude::ChildOf;
use bevy_ecs::system::Commands;
use bevy_transform::components::Transform;
use bumpalo::Bump;

#[derive(Clone)]
pub struct LoadedEntityParent(pub usize);

pub struct LoadedEntity<'a> {
    components: Vec<Box<dyn Any, &'a Bump>, &'static Bump>,
}

struct BumpUnpin {
    _unpinned: PhantomPinned,
    bump: Bump,
}

impl Deref for BumpUnpin {
    type Target = Bump;

    fn deref(&self) -> &Self::Target {
        &self.bump
    }
}

pub struct LevelData {
    total_component_count: usize,
    entities: MaybeUninit<Vec<LoadedEntity<'static>, &'static Bump>>,
    bump: Pin<Box<BumpUnpin>>,
}

unsafe impl Send for LevelData {}
unsafe impl Sync for LevelData {}

impl LevelData {
    pub fn new(estimated_allocation_size: usize, estimated_entity_count: usize) -> Self {
        let bump = Bump::with_capacity(estimated_allocation_size);
        let mut new_loaded_level = Self {
            total_component_count: 0,
            bump: std::boxed::Box::pin(BumpUnpin {
                _unpinned: PhantomPinned,
                bump,
            }),
            entities: MaybeUninit::uninit(),
        };

        let static_bump: &'static Bump = unsafe {
            let bump_ref = new_loaded_level.bump.as_ref().get_ref();
            std::mem::transmute(bump_ref)
        };
        new_loaded_level.entities = MaybeUninit::new(Vec::with_capacity_in(estimated_entity_count, static_bump));
        new_loaded_level
    }

    pub fn push_entity(&mut self, estimated_component_count: usize) -> usize {
        let static_bump: &'static Bump = unsafe {
            let bump_ref = self.bump.as_ref().get_ref();
            std::mem::transmute(bump_ref)
        };
        let entities = unsafe { self.entities.assume_init_mut() };
        let index = entities.len();
        let components = Vec::with_capacity_in(estimated_component_count, static_bump);
        let entity = LoadedEntity { components };
        entities.push(entity);
        index
    }

    pub fn push_component<T: Any + Send>(&mut self, entity_index: usize, component: T) {
        let entities = unsafe { self.entities.assume_init_mut() };
        let entity = &mut entities[entity_index];
        let static_bump: &'static Bump = unsafe {
            let bump_ref = self.bump.as_ref().get_ref();
            std::mem::transmute(bump_ref)
        };
        let boxed = Box::new_in(component, static_bump);
        entity.components.push(boxed);
        self.total_component_count += 1;
    }

    pub fn get_component_mut<T: Any>(&mut self, entity_index: usize) -> Option<&mut T> {
        let entities = unsafe { self.entities.assume_init_mut() };
        let entity = &mut entities[entity_index];
        for component in &mut entity.components {
            let component_type_id = component.as_ref().type_id();
            let expected_type_id = TypeId::of::<T>();
            if component_type_id == expected_type_id {
                return component.downcast_mut();
            }
        }
        None
    }

    #[inline(always)]
    pub fn entity_count(&self) -> usize {
        let entities = unsafe { self.entities.assume_init_ref() };
        entities.len()
    }

    #[inline(always)]
    pub fn memory_usage(&self) -> usize {
        self.bump.allocated_bytes()
    }

    #[inline(always)]
    pub fn component_count(&self) -> usize {
        self.total_component_count
    }


    pub fn import_into_world(&mut self, root_entity: Entity, commands: &mut Commands) {
        let bump_ref = &self.bump.as_ref().bump;
        let static_bump_ref: &'static Bump = unsafe { std::mem::transmute(bump_ref) };

        let entities = unsafe { self.entities.assume_init_ref() };

        // We allocate with the bump allocator here, that's why the function is on &mut. Otherwise it could race because
        // we make LevelData sync.
        let mut ecs_entities = Vec::<(Entity, Option<LoadedEntityParent>), &'static Bump>::with_capacity_in(
            entities.len(),
            static_bump_ref,
        );

        for loaded_entity in entities {
            let mut parent = Option::<LoadedEntityParent>::None;
            let mut entity = commands.spawn(());
            for loaded_component in &loaded_entity.components {
                let component_type_id = loaded_component.as_ref().type_id();
                if component_type_id == TypeId::of::<Transform>() {
                    entity.insert(Self::loaded_component_into::<Transform>(loaded_component));
                } else if component_type_id == TypeId::of::<LoadedEntityParent>() {
                    parent = Some(Self::loaded_component_into::<LoadedEntityParent>(
                        loaded_component,
                    ));
                } else if component_type_id == TypeId::of::<StaticRenderableComponent>() {
                    entity.insert(Self::loaded_component_into::<StaticRenderableComponent>(
                        loaded_component,
                    ));
                } else if component_type_id == TypeId::of::<DirectionalLightComponent>() {
                    entity.insert(Self::loaded_component_into::<DirectionalLightComponent>(
                        loaded_component,
                    ));
                } else if component_type_id == TypeId::of::<PointLightComponent>() {
                    entity.insert(Self::loaded_component_into::<PointLightComponent>(
                        loaded_component,
                    ));
                } else {
                    panic!("Unsupported type in LevelData");
                }
            }
            ecs_entities.push((entity.id(), parent));
        }

        for (entity, entity_parent_index_opt) in &ecs_entities {
            if let Some(entity_parent_index) = entity_parent_index_opt {
                commands
                    .entity(*entity)
                    .insert(ChildOf(ecs_entities[entity_parent_index.0].0));
            } else {
                commands
                    .entity(*entity)
                    .insert(ChildOf(root_entity));
            }
        }
    }

    fn loaded_component_into<T: Any + Sized + Clone>(component: &Box<dyn Any, &'static Bump>) -> T {
        let any_ref = component.as_ref();
        let t_ref = any_ref.downcast_ref::<T>().unwrap();
        t_ref.clone()
    }
}

impl Drop for LevelData {
    fn drop(&mut self) {
        unsafe {
            self.entities.assume_init_drop();
        }
    }
}
