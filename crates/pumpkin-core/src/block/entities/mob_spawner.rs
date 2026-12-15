use std::sync::{Arc, Mutex, PoisonError};

use pumpkin_data::entity::{EntityStatus, EntityType};
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::world::WorldEvent;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::bedrock::server::actor_event::ActorEventID;
use pumpkin_util::Difficulty;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use rand::RngExt;
use rand::rngs::ThreadRng;

use super::trial_spawner::{SpawnData, WeightedSpawnData};
use crate::block::entities::BlockEntity;
use crate::entity::EntityBase;
use crate::entity::mob::spawn::{EntitySpawnReason, finalize_spawn};
use crate::entity::r#type::self_and_passengers;
use crate::world::World;
use crate::world::game_event::GameEventContext;

const LIGHT_RANGE: (i32, i32) = (0, 15);

/// Vanilla `InclusiveRange.INT`.
fn read_light_limit(tag: &NbtTag) -> Option<(i32, i32)> {
    let (min, max) = match tag {
        NbtTag::Compound(range) => (
            range.get_numeric_int("min_inclusive")?,
            range.get_numeric_int("max_inclusive")?,
        ),
        NbtTag::IntArray(values) => match values.as_slice() {
            &[min, max] => (min, max),
            _ => return None,
        },
        NbtTag::List(values) => match values.as_slice() {
            [min, max] => (min.as_numeric_int()?, max.as_numeric_int()?),
            _ => return None,
        },
        value => {
            let value = value.as_numeric_int()?;
            (value, value)
        }
    };
    (min <= max).then_some((min, max))
}

/// Vanilla `SpawnData.CustomSpawnRules.isValidPosition`.
pub(super) fn custom_spawn_rules_allow(rules: &NbtCompound, world: &World, pos: &BlockPos) -> bool {
    let limit = |name: &str| {
        rules
            .get(name)
            .and_then(read_light_limit)
            .unwrap_or(LIGHT_RANGE)
    };
    let (block_min, block_max) = limit("block_light_limit");
    let (sky_min, sky_max) = limit("sky_light_limit");
    let block_light = i32::from(world.get_block_light_level(pos).unwrap_or(0));
    let sky_light = world.get_effective_sky_brightness(pos);
    (block_min..=block_max).contains(&block_light) && (sky_min..=sky_max).contains(&sky_light)
}

fn read_spawn_data(nbt: &NbtCompound) -> Option<SpawnData> {
    nbt.get_compound("entity")?;
    Some(SpawnData::from_nbt(nbt))
}

/// The entity tag's `Pos`, else a random spot around the spawner like vanilla `BaseSpawner` and `TrialSpawner`.
pub(super) fn spawn_position(
    entity_tag: &NbtCompound,
    pos: BlockPos,
    spawn_range: i32,
    rng: &mut ThreadRng,
) -> Vector3<f64> {
    match entity_tag.get_list("Pos") {
        Some([x, y, z]) => x
            .extract_double()
            .zip(y.extract_double())
            .zip(z.extract_double())
            .map(|((x, y), z)| Vector3::new(x, y, z)),
        _ => None,
    }
    .filter(|pos| pos.x.is_finite() && pos.y.is_finite() && pos.z.is_finite())
    .unwrap_or_else(|| {
        let range = f64::from(spawn_range);
        Vector3::new(
            f64::from(pos.0.x) + (rng.random::<f64>() - rng.random::<f64>()) * range + 0.5,
            f64::from(pos.0.y + rng.random_range(0..3) - 1),
            f64::from(pos.0.z) + (rng.random::<f64>() - rng.random::<f64>()) * range + 0.5,
        )
    })
}

/// Vanilla `ServerLevel.tryAddFreshEntityWithPassengers`.
pub(super) fn try_add_fresh_entity_with_passengers(
    world: &Arc<World>,
    entity: &Arc<dyn EntityBase>,
) -> bool {
    let entities = self_and_passengers(entity);
    if entities.iter().any(|entity| {
        world
            .get_entity_by_uuid(entity.get_entity().entity_uuid)
            .is_some()
    }) || !world.spawn_entity(entity.clone())
    {
        return false;
    }
    // Parents come first. A cancelled spawn must not leave a saved rider or spawn its children.
    for passenger in &entities[1..] {
        let Some(vehicle) = passenger.get_entity().get_vehicle() else {
            continue;
        };
        let parent = vehicle.get_entity();
        if world.get_entity_by_id(parent.entity_id).is_some()
            && !world.spawn_entity(passenger.clone())
        {
            parent.remove_passenger_sync(passenger.get_entity().entity_id);
        }
    }
    true
}

/// Vanilla `Level.hasNearbyAlivePlayer`.
fn is_near_player(world: &World, position: BlockPos, required_player_range: i32) -> bool {
    let center = position.to_centered_f64();
    let max_player_dist_sq = f64::from(required_player_range).powi(2);
    world.players.load().iter().any(|p| {
        p.gamemode.load() != pumpkin_util::GameMode::Spectator
            && p.living_entity.health.load() > 0.0
            && p.get_entity().pos.load().squared_distance_to_vec(&center) < max_player_dist_sq
    })
}

/// Vanilla `BaseSpawner`.
pub(crate) struct BaseSpawner {
    pub(crate) spawn_delay: i32,
    spawn_potentials: Vec<WeightedSpawnData>,
    next_spawn_data: Option<SpawnData>,
    min_spawn_delay: i32,
    max_spawn_delay: i32,
    spawn_count: i32,
    max_nearby_entities: i32,
    required_player_range: i32,
    spawn_range: i32,
    /// Set by `setNextSpawnData`, which the spawner block answers with a block update.
    pub next_spawn_data_changed: bool,
}

impl Default for BaseSpawner {
    fn default() -> Self {
        Self {
            spawn_delay: MobSpawnerBlockEntity::DEFAULT_DELAY,
            spawn_potentials: Vec::new(),
            next_spawn_data: None,
            min_spawn_delay: MobSpawnerBlockEntity::DEFAULT_MIN_SPAWN_DELAY,
            max_spawn_delay: MobSpawnerBlockEntity::DEFAULT_MAX_SPAWN_DELAY,
            spawn_count: MobSpawnerBlockEntity::DEFAULT_SPAWN_COUNT,
            max_nearby_entities: MobSpawnerBlockEntity::DEFAULT_MAX_NEARBY_ENTITIES,
            required_player_range: MobSpawnerBlockEntity::DEFAULT_REQUIRED_PLAYER_RANGE,
            spawn_range: MobSpawnerBlockEntity::DEFAULT_SPAWN_RANGE,
            next_spawn_data_changed: false,
        }
    }
}

impl BaseSpawner {
    /// Vanilla `BaseSpawner.load`.
    pub(crate) fn load(nbt: &NbtCompound) -> Self {
        let int = |name: &str, default: i32| nbt.get_numeric_int(name).unwrap_or(default);
        let next_spawn_data = nbt.get_compound("SpawnData").and_then(read_spawn_data);
        let spawn_potentials = nbt.get_list("SpawnPotentials").map_or_else(
            || {
                vec![WeightedSpawnData {
                    data: next_spawn_data.clone().unwrap_or_default(),
                    weight: 1,
                }]
            },
            WeightedSpawnData::read_list,
        );
        Self {
            spawn_delay: nbt
                .get_numeric_short("Delay")
                .map_or(MobSpawnerBlockEntity::DEFAULT_DELAY, i32::from),
            spawn_potentials,
            next_spawn_data,
            min_spawn_delay: int(
                "MinSpawnDelay",
                MobSpawnerBlockEntity::DEFAULT_MIN_SPAWN_DELAY,
            ),
            max_spawn_delay: int(
                "MaxSpawnDelay",
                MobSpawnerBlockEntity::DEFAULT_MAX_SPAWN_DELAY,
            ),
            spawn_count: int("SpawnCount", MobSpawnerBlockEntity::DEFAULT_SPAWN_COUNT),
            max_nearby_entities: int(
                "MaxNearbyEntities",
                MobSpawnerBlockEntity::DEFAULT_MAX_NEARBY_ENTITIES,
            ),
            required_player_range: int(
                "RequiredPlayerRange",
                MobSpawnerBlockEntity::DEFAULT_REQUIRED_PLAYER_RANGE,
            ),
            spawn_range: int("SpawnRange", MobSpawnerBlockEntity::DEFAULT_SPAWN_RANGE),
            next_spawn_data_changed: false,
        }
    }

    /// Vanilla `BaseSpawner.save`.
    pub(crate) fn save(&self, nbt: &mut NbtCompound) {
        nbt.put_short("Delay", self.spawn_delay as i16);
        nbt.put_short("MinSpawnDelay", self.min_spawn_delay as i16);
        nbt.put_short("MaxSpawnDelay", self.max_spawn_delay as i16);
        nbt.put_short("SpawnCount", self.spawn_count as i16);
        nbt.put_short("MaxNearbyEntities", self.max_nearby_entities as i16);
        nbt.put_short("RequiredPlayerRange", self.required_player_range as i16);
        nbt.put_short("SpawnRange", self.spawn_range as i16);
        if let Some(data) = &self.next_spawn_data {
            let mut compound = NbtCompound::new();
            data.write_nbt(&mut compound);
            nbt.put_compound("SpawnData", compound);
        }
        nbt.put(
            "SpawnPotentials",
            WeightedSpawnData::write_list(&self.spawn_potentials),
        );
    }

    fn set_next_spawn_data(&mut self, data: SpawnData) {
        self.next_spawn_data = Some(data);
        self.next_spawn_data_changed = true;
    }

    fn get_or_create_next_spawn_data(&mut self) -> &mut SpawnData {
        if self.next_spawn_data.is_none() {
            let data = WeightedSpawnData::get_random(&self.spawn_potentials)
                .cloned()
                .unwrap_or_default();
            self.set_next_spawn_data(data);
        }
        self.next_spawn_data.get_or_insert_default()
    }

    /// Vanilla `BaseSpawner.setEntityId`.
    pub(crate) fn set_entity_id(&mut self, entity_type: &'static EntityType) {
        self.get_or_create_next_spawn_data()
            .set_entity_id(entity_type);
    }

    fn entity_type(&self) -> Option<&'static EntityType> {
        self.next_spawn_data
            .as_ref()
            .and_then(|data| data.entity_type)
    }

    /// Vanilla `BaseSpawner.delay`, minus the event broadcast left to the caller.
    fn delay(&mut self) {
        self.spawn_delay = if self.max_spawn_delay <= self.min_spawn_delay {
            self.min_spawn_delay
        } else {
            self.min_spawn_delay
                + rand::rng().random_range(0..self.max_spawn_delay - self.min_spawn_delay)
        };
        if let Some(data) = WeightedSpawnData::get_random(&self.spawn_potentials).cloned() {
            self.set_next_spawn_data(data);
        }
    }

    /// Vanilla `BaseSpawner.serverTick`. Returns whether the spawner reset its delay, which
    /// vanilla follows with `broadcastEvent(level, pos, 1)`.
    #[expect(clippy::too_many_lines)]
    pub(crate) fn server_tick(&mut self, world: &Arc<World>, pos: BlockPos) -> bool {
        if !is_near_player(world, pos, self.required_player_range)
            || !world.level_info.load().game_rules.spawner_blocks_work
        {
            return false;
        }
        let delayed = self.spawn_delay == -1;
        if delayed {
            self.delay();
        }
        if self.spawn_delay > 0 {
            self.spawn_delay -= 1;
            return delayed;
        }

        let spawn_data = self.get_or_create_next_spawn_data().clone();
        let entity_tag = spawn_data.entity_to_spawn();
        let mut rng = rand::rng();
        let mut spawned = false;
        for _ in 0..self.spawn_count {
            let Some(entity_type) = spawn_data.entity_type else {
                self.delay();
                return true;
            };
            let spawn_pos = spawn_position(&entity_tag, pos, self.spawn_range, &mut rng);
            let spawn_block_pos = BlockPos::floored_v(spawn_pos);
            let spawn_box =
                entity_type.get_spawn_bounding_box(spawn_pos.x, spawn_pos.y, spawn_pos.z);
            if !World::is_valid(spawn_block_pos)
                || !world.is_space_empty(spawn_box)
                || !world.no_entity_collision(None, spawn_box)
            {
                continue;
            }
            if let Some(rules) = &spawn_data.custom_spawn_rules {
                if !entity_type.category.is_friendly
                    && world.level_info.load().difficulty == Difficulty::Peaceful
                {
                    continue;
                }
                if !custom_spawn_rules_allow(rules, world, &spawn_block_pos) {
                    continue;
                }
            } else if !crate::entity::r#type::check_spawn_rules(
                entity_type,
                world.as_ref(),
                &spawn_block_pos,
                world.is_thundering(),
                EntitySpawnReason::Spawner,
            ) {
                continue;
            }

            let entity =
                crate::entity::r#type::load_entity(entity_type, spawn_pos, &entity_tag, world);
            let base = entity.get_entity();
            for loaded in self_and_passengers(&entity) {
                loaded.get_entity().set_pos(spawn_pos);
            }

            let search_box = BoundingBox::from_block(&pos).expand_all(f64::from(self.spawn_range));
            let nearby = world
                .get_entities_of_type_at_box(&search_box, |other| other.id == entity_type.id)
                .len();
            if nearby as i32 >= self.max_nearby_entities {
                self.delay();
                return true;
            }

            base.set_rotation(rng.random::<f32>() * 360.0, 0.0);
            if let Some(mob) = entity.get_mob() {
                if (spawn_data.custom_spawn_rules.is_none()
                    && !mob.check_spawn_rules(world.as_ref()))
                    || !mob.check_spawn_obstruction(world.as_ref())
                {
                    continue;
                }
                let has_no_configuration =
                    entity_tag.child_tags.len() == 1 && entity_tag.get_string("id").is_some();
                if has_no_configuration {
                    finalize_spawn(&entity, world, EntitySpawnReason::Spawner, None);
                }
                if let Some(equipment) = &spawn_data.equipment {
                    mob.get_mob_entity()
                        .equip_from_table(entity.as_ref(), equipment);
                }
            }

            let mut event =
                crate::plugin::api::events::entity::spawner_spawn::SpawnerSpawnEvent::new(
                    base.entity_id,
                    pos,
                );
            if let Some(server) = world.server.upgrade() {
                event = server.plugin_manager.fire_blocking(&server, event);
            }
            if event.cancelled {
                spawned = true;
                continue;
            }

            if !try_add_fresh_entity_with_passengers(world, &entity) {
                self.delay();
                return true;
            }

            world.sync_world_event(WorldEvent::ParticlesMobblockSpawn, pos, 0);
            world.emit_game_event_with_context(
                GameEvent::EntityPlace.name(),
                spawn_block_pos.to_centered_f64(),
                &GameEventContext {
                    source_entity: Some(entity.as_ref()),
                },
            );
            if entity.get_mob().is_some() {
                world.send_entity_status(base, EntityStatus::Poof, ActorEventID::None);
            }
            spawned = true;
        }
        if spawned {
            self.delay();
        }
        spawned
    }
}

pub struct MobSpawnerBlockEntity {
    pub position: BlockPos,
    spawner: Mutex<BaseSpawner>,
}

impl MobSpawnerBlockEntity {
    pub const ID: &'static str = "minecraft:mob_spawner";
    pub const DEFAULT_DELAY: i32 = 20;
    pub const DEFAULT_MAX_SPAWN_DELAY: i32 = 800;
    pub const DEFAULT_MIN_SPAWN_DELAY: i32 = 200;
    pub const DEFAULT_SPAWN_COUNT: i32 = 4;
    pub const DEFAULT_SPAWN_RANGE: i32 = 4;
    pub const DEFAULT_MAX_NEARBY_ENTITIES: i32 = 6;
    pub const DEFAULT_REQUIRED_PLAYER_RANGE: i32 = 16;

    #[must_use]
    pub fn new(position: BlockPos, entity_type: Option<&'static EntityType>) -> Self {
        let mut spawner = BaseSpawner::default();
        if let Some(entity_type) = entity_type {
            spawner.set_entity_id(entity_type);
            spawner.next_spawn_data_changed = false;
        }
        Self {
            position,
            spawner: Mutex::new(spawner),
        }
    }

    pub(crate) fn spawner(&self) -> std::sync::MutexGuard<'_, BaseSpawner> {
        self.spawner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn delay_changed(&self, saved: &NbtCompound) -> bool {
        i32::from(self.spawner().spawn_delay as i16)
            != saved
                .get_numeric_int("Delay")
                .unwrap_or(Self::DEFAULT_DELAY)
    }

    #[must_use]
    pub fn spawn_count(&self) -> i32 {
        self.spawner().spawn_count
    }

    #[must_use]
    pub fn spawn_range(&self) -> i32 {
        self.spawner().spawn_range
    }

    #[must_use]
    pub fn delay(&self) -> i32 {
        self.spawner().spawn_delay
    }

    pub fn set_entity_type(&self, entity_type: &'static EntityType) {
        let mut spawner = self.spawner();
        spawner.set_entity_id(entity_type);
        spawner.next_spawn_data_changed = false;
    }
}

impl BlockEntity for MobSpawnerBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        let (delayed, changed) = {
            let mut spawner = self.spawner();
            let delayed = spawner.server_tick(world, self.position);
            (
                delayed,
                std::mem::take(&mut spawner.next_spawn_data_changed),
            )
        };
        if changed && let Some(entity) = world.get_block_entity(&self.position) {
            world.update_block_entity(&entity);
        }
        if delayed {
            world.add_synced_block_event(self.position, 1, 0);
        }
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        Self {
            position,
            spawner: Mutex::new(BaseSpawner::load(nbt)),
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.spawner().save(nbt);
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.spawner.try_lock().ok()?.save(&mut nbt);
        nbt.child_tags.shift_remove("SpawnPotentials");
        Some(nbt)
    }

    fn bedrock_block_actor_data(
        &self,
        _state_id: pumpkin_data::BlockStateId,
    ) -> Option<NbtCompound> {
        let spawner = self.spawner.try_lock().ok()?;
        let entity_id = spawner.entity_type().map_or_else(String::new, |et| {
            super::bedrock::bedrock_item_name(et.resource_name)
        });
        Some(
            super::bedrock::BedrockBlockActorBuilder::new("MobSpawner", self.position)
                .movable(false)
                .put_string("EntityIdentifier", entity_id)
                .put_short("Delay", spawner.spawn_delay as i16)
                .put_short("MinSpawnDelay", spawner.min_spawn_delay as i16)
                .put_short("MaxSpawnDelay", spawner.max_spawn_delay as i16)
                .put_short("SpawnCount", spawner.spawn_count as i16)
                .put_short("MaxNearbyEntities", spawner.max_nearby_entities as i16)
                .put_short("RequiredPlayerRange", spawner.required_player_range as i16)
                .put_short("SpawnRange", spawner.spawn_range as i16)
                .put_float("DisplayEntityWidth", 0.8)
                .put_float("DisplayEntityHeight", 1.8)
                .put_float("DisplayEntityScale", 1.0)
                .finish(),
        )
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn potential(entity_id: Option<&str>, weight: i32) -> NbtTag {
        let mut data = NbtCompound::new();
        if let Some(id) = entity_id {
            let mut entity = NbtCompound::new();
            entity.put_string("id", id.to_string());
            data.put_compound("entity", entity);
        }
        let mut entry = NbtCompound::new();
        entry.put_compound("data", data);
        entry.put_int("weight", weight);
        NbtTag::Compound(entry)
    }

    fn saved_potentials(saved: &NbtCompound) -> Vec<(Option<String>, i32)> {
        saved
            .get_list("SpawnPotentials")
            .unwrap_or_default()
            .iter()
            .filter_map(NbtTag::extract_compound)
            .map(|entry| {
                let id = entry
                    .get_compound("data")
                    .and_then(|data| data.get_compound("entity"))
                    .and_then(|entity| entity.get_string("id"))
                    .map(str::to_string);
                (id, entry.get_numeric_int("weight").unwrap_or(-1))
            })
            .collect()
    }

    #[test]
    fn spawn_potentials_keep_valid_entries_like_vanilla_codec() {
        let mut nbt = NbtCompound::new();
        nbt.put_list(
            "SpawnPotentials",
            vec![
                potential(Some("minecraft:pig"), 3),
                potential(None, 1),
                potential(Some("bat"), -1),
                potential(Some("cow"), 0),
            ],
        );
        nbt.put_compound("SpawnData", NbtCompound::new());
        let mut saved = NbtCompound::new();
        BaseSpawner::load(&nbt).save(&mut saved);

        assert_eq!(
            saved_potentials(&saved),
            vec![
                (Some("minecraft:pig".to_string()), 3),
                (Some("minecraft:cow".to_string()), 0),
            ]
        );
        assert!(saved.get_compound("SpawnData").is_none());
    }
}
