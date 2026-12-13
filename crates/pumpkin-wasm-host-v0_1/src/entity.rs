use std::sync::Arc;
use wasmtime::component::{Access, HasSelf, Resource};

use pumpkin_util::math::vector3::Vector3;

use crate::{
    events::to_wasm_position,
    pumpkin::plugin::{
        common::{EntityPose, NbtTree as WitNbtTree, Position},
        entity::Host,
        entity_types,
        text::TextComponent,
        uuid::Uuid,
        world::{
            BlockPos as WitBlockPos, BoundingBox as WitBoundingBox, Entity, HostEntity,
            LivingEntity as WitLivingEntity, Mob as WitMob,
            RayTraceBlockResult as WitRayTraceBlockResult,
            RayTraceEntityResult as WitRayTraceEntityResult, RaycastResult as WitRaycastResult,
            World,
        },
    },
    uuid::UuidExt,
    world::to_wasm_block_direction,
};
use pumpkin_data::entity::EntityPose as InternalEntityPose;
use pumpkin_wasm_host_common::state::PluginHostState;

impl Host for PluginHostState {}
impl entity_types::Host for PluginHostState {}

fn active_plugin(
    state: &PluginHostState,
) -> wasmtime::Result<Arc<pumpkin_wasm_host_common::plugin::WasmPlugin>> {
    state
        .plugin
        .as_ref()
        .and_then(std::sync::Weak::upgrade)
        .ok_or_else(|| wasmtime::Error::msg("Plugin instance not available"))
}

const fn map_entity_pose(pose: InternalEntityPose) -> EntityPose {
    match pose {
        InternalEntityPose::Standing => EntityPose::Standing,
        InternalEntityPose::FallFlying => EntityPose::FallFlying,
        InternalEntityPose::Sleeping => EntityPose::Sleeping,
        InternalEntityPose::Swimming => EntityPose::Swimming,
        InternalEntityPose::SpinAttack => EntityPose::SpinAttack,
        InternalEntityPose::Crouching => EntityPose::Crouching,
        InternalEntityPose::LongJumping => EntityPose::LongJumping,
        InternalEntityPose::Dying => EntityPose::Dying,
        InternalEntityPose::Croaking => EntityPose::Croaking,
        InternalEntityPose::UsingTongue => EntityPose::UsingTongue,
        InternalEntityPose::Sitting => EntityPose::Sitting,
        InternalEntityPose::Roaring => EntityPose::Roaring,
        InternalEntityPose::Sniffing => EntityPose::Sniffing,
        InternalEntityPose::Emerging => EntityPose::Emerging,
        InternalEntityPose::Digging => EntityPose::Digging,
        InternalEntityPose::Sliding => EntityPose::Sliding,
        InternalEntityPose::Shooting => EntityPose::Shooting,
        InternalEntityPose::Inhaling => EntityPose::Inhaling,
    }
}

impl HostEntity for PluginHostState {
    fn set_arrow_damage(&mut self, this: Resource<Entity>, amount: f64) -> wasmtime::Result<bool> {
        let entity = self.get(&this)?;
        let Some(arrow) = entity
            .cast_any()
            .downcast_ref::<pumpkin_core::entity::projectile::arrow::ArrowEntity>()
        else {
            return Ok(false);
        };
        if !amount.is_finite() || amount < 0.0 {
            return Ok(false);
        }
        arrow.set_base_damage(amount);
        Ok(true)
    }

    fn get_id(&mut self, entity: Resource<Entity>) -> wasmtime::Result<u32> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().entity_id as u32)
    }

    fn get_uuid(&mut self, entity: Resource<Entity>) -> wasmtime::Result<Uuid> {
        let entity = self.get(&entity)?;
        Ok(Uuid::to_wit(&entity.get_entity().entity_uuid))
    }

    fn get_type(&mut self, entity: Resource<Entity>) -> wasmtime::Result<entity_types::EntityType> {
        let entity = self.get(&entity)?;
        to_wit_entity_type(entity.get_entity().entity_type)
    }

    fn get_position(&mut self, entity: Resource<Entity>) -> wasmtime::Result<Position> {
        let entity = self.get(&entity)?;
        Ok(to_wasm_position(entity.get_entity().pos.load()))
    }

    fn get_world(&mut self, entity: Resource<Entity>) -> wasmtime::Result<Resource<World>> {
        let entity = self.get(&entity)?;
        let world = entity.get_entity().world.load_full();
        self.add(world)
            .map_err(|_| wasmtime::Error::msg("failed to add world resource"))
    }

    fn get_yaw(&mut self, entity: Resource<Entity>) -> wasmtime::Result<f32> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().yaw.load())
    }

    fn get_pitch(&mut self, entity: Resource<Entity>) -> wasmtime::Result<f32> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().pitch.load())
    }

    fn get_head_yaw(&mut self, entity: Resource<Entity>) -> wasmtime::Result<f32> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().head_yaw.load())
    }

    fn is_on_ground(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .on_ground
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn is_sneaking(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .sneaking
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn is_sprinting(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .sprinting
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn is_invisible(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .invisible
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn is_glowing(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .glowing
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn get_velocity(&mut self, entity: Resource<Entity>) -> wasmtime::Result<Position> {
        let entity = self.get(&entity)?;
        Ok(to_wasm_position(entity.get_entity().velocity.load()))
    }

    fn set_sneaking(&mut self, entity: Resource<Entity>, sneaking: bool) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_sneaking(sneaking);
        Ok(())
    }

    fn set_sprinting(&mut self, entity: Resource<Entity>, sprinting: bool) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_sprinting(sprinting);
        Ok(())
    }

    fn is_swimming(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .swimming
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn set_invisible(&mut self, entity: Resource<Entity>, invisible: bool) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_invisible(invisible);
        Ok(())
    }

    fn set_glowing(&mut self, entity: Resource<Entity>, glowing: bool) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_glowing(glowing);
        Ok(())
    }

    fn is_fall_flying(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .fall_flying
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn set_fall_flying(
        &mut self,
        entity: Resource<Entity>,
        fall_flying: bool,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_fall_flying(fall_flying);
        Ok(())
    }

    fn is_on_fire(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .fire_ticks
            .load(std::sync::atomic::Ordering::Relaxed)
            > 0)
    }

    fn set_on_fire(&mut self, entity: Resource<Entity>, on_fire: bool) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_on_fire(on_fire);
        Ok(())
    }

    fn get_pose(&mut self, entity: Resource<Entity>) -> wasmtime::Result<EntityPose> {
        let entity = self.get(&entity)?;
        Ok(map_entity_pose(entity.get_entity().pose.load()))
    }

    fn get_name(&mut self, entity: Resource<Entity>) -> wasmtime::Result<Resource<TextComponent>> {
        let entity = self.get(&entity)?;
        let name = entity.get_name();
        self.add(name)
            .map_err(|_| wasmtime::Error::msg("failed to add text component resource"))
    }

    fn set_custom_name(
        &mut self,
        entity: Resource<Entity>,
        name: Resource<TextComponent>,
    ) -> wasmtime::Result<()> {
        let text = self.take(name)?;
        let entity_base = self.get(&entity)?;
        entity_base.set_custom_name(text);
        Ok(())
    }

    fn get_custom_name(
        &mut self,
        entity: Resource<Entity>,
    ) -> wasmtime::Result<Option<Resource<TextComponent>>> {
        let entity = self.get(&entity)?;
        let name = entity.get_entity().custom_name.load();
        if let Some(name) = name.as_ref() {
            Ok(Some(self.add(name.clone()).map_err(|_| {
                wasmtime::Error::msg("failed to add text component resource")
            })?))
        } else {
            Ok(None)
        }
    }

    fn set_custom_name_visible(
        &mut self,
        entity: Resource<Entity>,
        visible: bool,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_custom_name_visible(visible);
        Ok(())
    }

    fn is_custom_name_visible(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .custom_name_visible
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn is_invulnerable(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .invulnerable
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn set_invulnerable(
        &mut self,
        entity: Resource<Entity>,
        invulnerable: bool,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity
            .get_entity()
            .invulnerable
            .store(invulnerable, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    fn get_fire_ticks(&mut self, entity: Resource<Entity>) -> wasmtime::Result<i32> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .fire_ticks
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn set_fire_ticks(&mut self, entity: Resource<Entity>, ticks: i32) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity
            .get_entity()
            .fire_ticks
            .store(ticks, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    fn get_fall_distance(&mut self, entity: Resource<Entity>) -> wasmtime::Result<f32> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().fall_distance.load() as f32)
    }

    fn set_fall_distance(
        &mut self,
        entity: Resource<Entity>,
        distance: f32,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().fall_distance.store(f64::from(distance));
        Ok(())
    }

    fn is_silent(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().is_silent())
    }

    fn set_silent(&mut self, entity: Resource<Entity>, silent: bool) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_silent(silent);
        Ok(())
    }

    fn has_gravity(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(!entity.get_entity().has_no_gravity())
    }

    fn set_has_gravity(&mut self, entity: Resource<Entity>, gravity: bool) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_has_no_gravity(!gravity);
        Ok(())
    }

    fn get_eye_height(&mut self, entity: Resource<Entity>) -> wasmtime::Result<f32> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().entity_dimension.load().eye_height)
    }

    fn get_eye_position(&mut self, entity: Resource<Entity>) -> wasmtime::Result<Position> {
        let entity = self.get(&entity)?;
        Ok(to_wasm_position(entity.get_eye_pos()))
    }

    fn get_nearby_entities(
        &mut self,
        entity: Resource<Entity>,
        x: f64,
        y: f64,
        z: f64,
    ) -> wasmtime::Result<Vec<Resource<Entity>>> {
        let entity = self.get(&entity)?.clone();
        let pos = entity.get_entity().pos.load();
        let box_range = pumpkin_util::math::boundingbox::BoundingBox::new(
            Vector3::new(pos.x - x, pos.y - y, pos.z - z),
            Vector3::new(pos.x + x, pos.y + y, pos.z + z),
        );
        let world = entity.get_entity().world.load_full();
        // Players are kept in their own list, outside the entity query.
        let mut added = std::collections::HashSet::from([entity.get_entity().entity_id]);

        let mut result = Vec::new();
        for e in world.get_entities_at_box(&box_range) {
            if added.insert(e.get_entity().entity_id) {
                result.push(
                    self.add(e)
                        .map_err(|_| wasmtime::Error::msg("failed to add entity resource"))?,
                );
            }
        }
        for player in world.get_players_at_box(&box_range) {
            let player: Arc<dyn pumpkin_core::entity::EntityBase> = player;
            if added.insert(player.get_entity().entity_id) {
                result.push(
                    self.add(player)
                        .map_err(|_| wasmtime::Error::msg("failed to add entity resource"))?,
                );
            }
        }
        Ok(result)
    }

    fn get_vehicle(
        &mut self,
        entity: Resource<Entity>,
    ) -> wasmtime::Result<Option<Resource<Entity>>> {
        let entity = self.get(&entity)?.clone();
        if let Some(v) = entity.get_entity().get_vehicle() {
            Ok(Some(self.add(v).map_err(|_| {
                wasmtime::Error::msg("failed to add entity resource")
            })?))
        } else {
            Ok(None)
        }
    }

    fn get_passengers(
        &mut self,
        entity: Resource<Entity>,
    ) -> wasmtime::Result<Vec<Resource<Entity>>> {
        let entity = self.get(&entity)?.clone();
        let passengers = entity
            .get_entity()
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut result = Vec::new();
        for p in passengers.iter() {
            result.push(
                self.add(Arc::clone(p))
                    .map_err(|_| wasmtime::Error::msg("failed to add entity resource"))?,
            );
        }
        Ok(result)
    }

    fn get_bounding_box(&mut self, entity: Resource<Entity>) -> wasmtime::Result<WitBoundingBox> {
        let entity = self.get(&entity)?;
        let bb = entity.get_entity().bounding_box.load();
        Ok(WitBoundingBox {
            min: to_wasm_position(bb.min),
            max: to_wasm_position(bb.max),
        })
    }

    fn is_in_water(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .touching_water
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn is_in_lava(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .touching_lava
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn get_ticks_lived(&mut self, entity: Resource<Entity>) -> wasmtime::Result<i32> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .tick_count
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn set_ticks_lived(&mut self, entity: Resource<Entity>, ticks: i32) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity
            .get_entity()
            .tick_count
            .store(ticks, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    fn get_width(&mut self, entity: Resource<Entity>) -> wasmtime::Result<f32> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().entity_dimension.load().width)
    }

    fn get_height(&mut self, entity: Resource<Entity>) -> wasmtime::Result<f32> {
        let entity = self.get(&entity)?;
        Ok(entity.get_entity().entity_dimension.load().height)
    }

    fn set_rotation(
        &mut self,
        entity: Resource<Entity>,
        yaw: f32,
        pitch: f32,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_rotation(yaw, pitch);
        Ok(())
    }

    fn has_visual_fire(&mut self, entity: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .has_visual_fire
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn set_visual_fire(
        &mut self,
        entity: Resource<Entity>,
        visual_fire: bool,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().set_on_fire(visual_fire);
        Ok(())
    }

    fn get_portal_cooldown(&mut self, entity: Resource<Entity>) -> wasmtime::Result<u32> {
        let entity = self.get(&entity)?;
        Ok(entity
            .get_entity()
            .portal_cooldown
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn set_portal_cooldown(
        &mut self,
        entity: Resource<Entity>,
        cooldown: u32,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity
            .get_entity()
            .portal_cooldown
            .store(cooldown, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    fn get_remaining_air(&mut self, entity: Resource<Entity>) -> wasmtime::Result<i32> {
        let entity = self.get(&entity)?;
        Ok(entity.get_player().map_or(0, |player| {
            player
                .breath_manager
                .air_supply
                .load(std::sync::atomic::Ordering::Relaxed)
        }))
    }

    fn set_remaining_air(&mut self, entity: Resource<Entity>, air: i32) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        if let Some(player) = entity.get_player() {
            player
                .breath_manager
                .air_supply
                .store(air, std::sync::atomic::Ordering::Relaxed);
            player.breath_manager.send_air_supply(player);
        }
        Ok(())
    }

    fn get_max_air(&mut self, _entity: Resource<Entity>) -> wasmtime::Result<i32> {
        Ok(pumpkin_core::entity::breath::MAX_AIR)
    }

    fn remove(&mut self, entity: Resource<Entity>) -> wasmtime::Result<()> {
        let entity = self.get(&entity)?;
        entity.get_entity().remove();
        Ok(())
    }

    fn raycast(
        &mut self,
        entity: Resource<Entity>,
        max_distance: f64,
        fluid_handling: bool,
    ) -> wasmtime::Result<Option<WitRaycastResult>> {
        let entity = self.get(&entity)?;
        let start = entity.get_eye_pos();
        let direction = entity.get_looking_vector();
        let end = start + direction * max_distance;
        let world = entity.get_entity().world.load_full();

        let hit = world.ray_trace_block(start, end, fluid_handling);

        Ok(hit.map(|(pos, face, _)| WitRaycastResult {
            pos: WitBlockPos {
                x: pos.0.x,
                y: pos.0.y,
                z: pos.0.z,
            },
            face: to_wasm_block_direction(face),
        }))
    }

    fn ray_trace_block(
        &mut self,
        entity: Resource<Entity>,
        max_distance: f64,
        include_fluids: bool,
    ) -> wasmtime::Result<Option<WitRayTraceBlockResult>> {
        let entity = self.get(&entity)?;
        let start = entity.get_eye_pos();
        let direction = entity.get_looking_vector();
        let end = start + direction * max_distance;
        let world = entity.get_entity().world.load_full();

        let hit = world.ray_trace_block(start, end, include_fluids);

        Ok(hit.map(|(pos, face, hit_pos)| WitRayTraceBlockResult {
            pos: WitBlockPos {
                x: pos.0.x,
                y: pos.0.y,
                z: pos.0.z,
            },
            face: to_wasm_block_direction(face),
            hit_pos: to_wasm_position(hit_pos),
        }))
    }

    fn ray_trace_entity(
        &mut self,
        entity: Resource<Entity>,
        max_distance: f64,
    ) -> wasmtime::Result<Option<WitRayTraceEntityResult>> {
        let entity_base = self.get(&entity)?;
        let start = entity_base.get_eye_pos();
        let direction = entity_base.get_looking_vector();
        let end = start + direction * max_distance;
        let world = entity_base.get_entity().world.load_full();
        let self_id = entity_base.get_entity().entity_id;

        let hits = world.ray_trace_entities(start, end);
        for (hit_entity, hit_pos, distance) in hits {
            if hit_entity.get_entity().entity_id != self_id {
                let entity_res = self
                    .add(hit_entity)
                    .map_err(|_| wasmtime::Error::msg("failed to add entity resource"))?;
                return Ok(Some(WitRayTraceEntityResult {
                    entity: entity_res,
                    hit_pos: to_wasm_position(hit_pos),
                    distance,
                }));
            }
        }

        Ok(None)
    }

    fn get_target_entity(
        &mut self,
        entity: Resource<Entity>,
        max_distance: f64,
    ) -> wasmtime::Result<Option<Resource<Entity>>> {
        let res = self.ray_trace_entity(entity, max_distance)?;
        Ok(res.map(|r| r.entity))
    }

    fn set_custom_data(
        &mut self,
        this: Resource<Entity>,
        namespace: String,
        key: String,
        value: WitNbtTree,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&this)?;
        let base_entity = entity.get_entity();
        let tag = super::common::from_wit_nbt_tree(&value).map_err(wasmtime::Error::msg)?;
        base_entity.set_custom_data(&namespace, &key, tag);
        Ok(())
    }

    fn get_nbt(&mut self, this: Resource<Entity>) -> wasmtime::Result<String> {
        let mut nbt = pumpkin_nbt::compound::NbtCompound::new();
        self.get(&this)?.write_nbt(&mut nbt);
        Ok(nbt.to_string())
    }

    fn get_custom_data(
        &mut self,
        this: Resource<Entity>,
        namespace: String,
        key: String,
    ) -> wasmtime::Result<Option<WitNbtTree>> {
        let entity = self.get(&this)?;
        let base_entity = entity.get_entity();
        let tag = base_entity.get_custom_data(&namespace, &key);
        Ok(tag.map(super::common::to_wit_nbt_tree))
    }

    fn remove_custom_data(
        &mut self,
        this: Resource<Entity>,
        namespace: String,
        key: String,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&this)?;
        let base_entity = entity.get_entity();
        base_entity.remove_custom_data(&namespace, &key);
        Ok(())
    }

    fn has_custom_data(
        &mut self,
        this: Resource<Entity>,
        namespace: String,
        key: String,
    ) -> wasmtime::Result<bool> {
        let entity = self.get(&this)?;
        let base_entity = entity.get_entity();
        Ok(base_entity.has_custom_data(&namespace, &key))
    }

    fn as_living(
        &mut self,
        this: Resource<Entity>,
    ) -> wasmtime::Result<Option<Resource<WitLivingEntity>>> {
        let entity = self.get(&this)?.clone();
        if entity.get_living_entity().is_some() {
            Ok(Some(self.add(entity)?))
        } else {
            Ok(None)
        }
    }

    fn as_mob(&mut self, this: Resource<Entity>) -> wasmtime::Result<Option<Resource<WitMob>>> {
        let entity = self.get(&this)?.clone();
        if entity.get_mob().is_some() {
            Ok(Some(self.add(entity)?))
        } else {
            Ok(None)
        }
    }

    fn is_living(&mut self, this: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&this)?;
        Ok(entity.get_living_entity().is_some())
    }

    fn is_mob(&mut self, this: Resource<Entity>) -> wasmtime::Result<bool> {
        let entity = self.get(&this)?;
        Ok(entity.get_mob().is_some())
    }

    fn get_owner(
        &mut self,
        this: Resource<Entity>,
    ) -> wasmtime::Result<Option<crate::pumpkin::plugin::uuid::Uuid>> {
        use crate::uuid::UuidExt;
        use pumpkin_core::entity::area_effect_cloud::AreaEffectCloudEntity;

        let entity = self.get(&this)?;
        let owner = entity
            .get_projectile_owner()
            .and_then(|owner| owner.uuid())
            .or_else(|| {
                let cloud = entity.cast_any().downcast_ref::<AreaEffectCloudEntity>()?;
                cloud.owner.uuid()
            })
            .or_else(|| entity.get_mob()?.get_owner_uuid());
        Ok(owner.map(|id| crate::pumpkin::plugin::uuid::Uuid::to_wit(&id)))
    }

    fn get_potion_effects(
        &mut self,
        this: Resource<Entity>,
    ) -> wasmtime::Result<Vec<crate::pumpkin::plugin::status_effect::StatusEffectInstance>> {
        use pumpkin_core::{
            entity::{
                area_effect_cloud::AreaEffectCloudEntity,
                projectile::{
                    lingering_potion::LingeringPotionEntity, splash_potion::SplashPotionEntity,
                },
            },
            item::potion::PotionContents,
        };

        let entity = self.get(&this)?;
        let any = entity.cast_any();
        let stack = |stack: &std::sync::RwLock<pumpkin_data::item_stack::ItemStack>| {
            let stack = stack
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            PotionContents::read_potion_effects(&stack)
        };
        let effects = any
            .downcast_ref::<SplashPotionEntity>()
            .map(|potion| stack(&potion.item_stack))
            .or_else(|| {
                any.downcast_ref::<LingeringPotionEntity>()
                    .map(|potion| stack(&potion.item_stack))
            })
            .or_else(|| {
                any.downcast_ref::<AreaEffectCloudEntity>().map(|cloud| {
                    cloud
                        .effects
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone()
                })
            })
            .unwrap_or_default();
        Ok(effects
            .into_iter()
            .filter_map(crate::status_effect::potion_effect_to_wasm)
            .collect())
    }

    fn get_shared_flags(&mut self, this: Resource<Entity>) -> wasmtime::Result<u8> {
        let flags = &self.get(&this)?.get_entity().flags;
        Ok(flags
            .load(std::sync::atomic::Ordering::Relaxed)
            .cast_unsigned())
    }

    fn drop(&mut self, rep: Resource<Entity>) -> wasmtime::Result<()> {
        self.drop(rep)
    }
}

impl crate::pumpkin::plugin::world::HostEntityWithStore<PluginHostState>
    for HasSelf<PluginHostState>
{
    async fn set_velocity(
        mut host: Access<'_, PluginHostState, Self>,
        entity: Resource<Entity>,
        velocity: Position,
    ) -> wasmtime::Result<()> {
        let (entity, plugin) = {
            let state = host.get();
            (state.get(&entity)?.clone(), active_plugin(state)?)
        };
        let velocity = Vector3::new(velocity.0, velocity.1, velocity.2);
        // Storing the velocity alone never reaches a client: nothing sends it for an entity
        // that does not move on its own, and a client simulates its own player.
        plugin
            .store
            .pump_blocking(&mut host, move || {
                if let Some(player) = entity.get_player() {
                    player.set_velocity(velocity);
                } else {
                    entity.get_entity().set_velocity(velocity);
                }
            })
            .await
    }

    async fn teleport(
        mut host: Access<'_, PluginHostState, Self>,
        entity: Resource<Entity>,
        pos: Position,
        world: Resource<World>,
    ) -> wasmtime::Result<()> {
        let (entity, world, plugin) = {
            let state = host.get();
            let world = state.take(world)?;
            let entity = state.get(&entity)?.clone();
            (entity, world, active_plugin(state)?)
        };
        let pos = Vector3::new(pos.0, pos.1, pos.2);
        plugin
            .store
            .pump_blocking(&mut host, move || entity.teleport(pos, None, None, world))
            .await
    }

    async fn set_swimming(
        mut host: Access<'_, PluginHostState, Self>,
        entity: Resource<Entity>,
        swimming: bool,
    ) -> wasmtime::Result<()> {
        let (entity, plugin) = {
            let state = host.get();
            (state.get(&entity)?.clone(), active_plugin(state)?)
        };
        plugin
            .store
            .pump_blocking(&mut host, move || {
                entity.get_entity().set_swimming(swimming);
            })
            .await
    }

    async fn set_vehicle(
        mut host: Access<'_, PluginHostState, Self>,
        entity: Resource<Entity>,
        vehicle: Option<Resource<Entity>>,
    ) -> wasmtime::Result<()> {
        let (entity, vehicle, plugin) = {
            let state = host.get();
            let entity = state.get(&entity)?.clone();
            let vehicle = vehicle.map(|vehicle| state.take(vehicle)).transpose()?;
            (entity, vehicle, active_plugin(state)?)
        };
        plugin
            .store
            .pump_blocking(&mut host, move || {
                if let Some(current_vehicle) = entity.get_entity().get_vehicle() {
                    current_vehicle
                        .get_entity()
                        .remove_passenger(entity.get_entity().entity_id);
                }
                if let Some(vehicle) = vehicle {
                    vehicle
                        .get_entity()
                        .add_passenger(Arc::clone(&vehicle), entity);
                }
            })
            .await
    }

    async fn add_passenger(
        mut host: Access<'_, PluginHostState, Self>,
        entity: Resource<Entity>,
        passenger: Resource<Entity>,
    ) -> wasmtime::Result<()> {
        let (entity, passenger, plugin) = {
            let state = host.get();
            (
                state.get(&entity)?.clone(),
                state.take(passenger)?,
                active_plugin(state)?,
            )
        };
        plugin
            .store
            .pump_blocking(&mut host, move || {
                entity
                    .get_entity()
                    .add_passenger(Arc::clone(&entity), passenger);
            })
            .await
    }

    async fn remove_passenger(
        mut host: Access<'_, PluginHostState, Self>,
        entity: Resource<Entity>,
        passenger: Resource<Entity>,
    ) -> wasmtime::Result<()> {
        let (entity, passenger_id, plugin) = {
            let state = host.get();
            let entity = state.get(&entity)?.clone();
            let passenger = state.take(passenger)?;
            (
                entity,
                passenger.get_entity().entity_id,
                active_plugin(state)?,
            )
        };
        plugin
            .store
            .pump_blocking(&mut host, move || {
                entity.get_entity().remove_passenger(passenger_id);
            })
            .await
    }

    async fn eject_passengers(
        mut host: Access<'_, PluginHostState, Self>,
        entity: Resource<Entity>,
    ) -> wasmtime::Result<()> {
        let (entity, plugin) = {
            let state = host.get();
            (state.get(&entity)?.clone(), active_plugin(state)?)
        };
        plugin
            .store
            .pump_blocking(&mut host, move || {
                let passenger_ids: Vec<i32> = entity
                    .get_entity()
                    .passengers
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .map(|passenger| passenger.get_entity().entity_id)
                    .collect();
                for passenger_id in passenger_ids {
                    entity.get_entity().remove_passenger(passenger_id);
                }
            })
            .await
    }
}

pub(crate) fn to_wit_entity_type(
    entity_type: &pumpkin_data::entity::EntityType,
) -> wasmtime::Result<entity_types::EntityType> {
    use pumpkin_data::entity::EntityType;

    // API 0.1 has no case for what 26.4 added.
    let entity_type = match entity_type.id {
        id if id == EntityType::FROSTBITE.id => &EntityType::ZOMBIE,
        id if id == EntityType::ICE_BALL.id => &EntityType::SNOWBALL,
        _ => entity_type,
    };
    let index = crate::names::ENTITY_TYPES
        .iter()
        .position(|known| known.is_some_and(|known| known.id == entity_type.id))
        .ok_or_else(|| {
            wasmtime::Error::msg(format!(
                "Unknown entity type: {}",
                entity_type.resource_name
            ))
        })?;

    // SAFETY: `ENTITY_TYPES` has one entry for each case of the WIT enum, in order.
    Ok(unsafe { std::mem::transmute::<u8, entity_types::EntityType>(index as u8) })
}

pub(crate) fn from_wit_entity_type(
    entity_type: entity_types::EntityType,
) -> wasmtime::Result<&'static pumpkin_data::entity::EntityType> {
    crate::names::ENTITY_TYPES[entity_type as usize]
        .ok_or_else(|| wasmtime::Error::msg(format!("Unknown entity type: {entity_type:?}")))
}
