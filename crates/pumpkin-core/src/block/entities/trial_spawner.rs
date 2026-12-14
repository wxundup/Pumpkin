use rustc_hash::FxHashSet;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};

use pumpkin_data::BlockDirection;
use pumpkin_data::block_properties::{TrialSpawnerLikeProperties, TrialSpawnerState};
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::potion::Effect;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::trial_spawner::TrialSpawnerKey;
use pumpkin_data::world::WorldEvent;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::Difficulty;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;
use uuid::Uuid;

use super::BlockEntity;
use super::mob_spawner::{
    custom_spawn_rules_allow, spawn_position, try_add_fresh_entity_with_passengers,
};
use crate::block::blocks::redstone::dispenser::spawn_item;
use crate::entity::EntityBase;
use crate::entity::mob::spawn::{EntitySpawnReason, finalize_spawn};
use crate::entity::player::Player;
use crate::entity::r#type::self_and_passengers;
use crate::world::World;
use crate::world::game_event::GameEventContext;

/// Flame particle type used by trial spawners for world events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrialSpawnerFlameParticle {
    Normal = 0,
    Ominous = 1,
}

impl TrialSpawnerFlameParticle {
    #[must_use]
    pub const fn encode(self) -> i32 {
        self as i32
    }

    #[must_use]
    pub const fn decode(data: i32) -> Self {
        if data == 1 {
            Self::Ominous
        } else {
            Self::Normal
        }
    }
}

/// Player detector strategies for the trial spawner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PlayerDetector {
    #[default]
    NoCreativePlayers,
    IncludingCreativePlayers,
    Sheep,
}

impl PlayerDetector {
    /// Vanilla `PlayerDetector.detect`.
    #[must_use]
    pub fn detect(
        &self,
        world: &World,
        spawner_pos: BlockPos,
        required_player_range: f64,
        require_line_of_sight: bool,
    ) -> Vec<Uuid> {
        let center = spawner_pos.to_centered_f64();
        let in_sight = |eye: Vector3<f64>| {
            !require_line_of_sight || TrialSpawner::in_line_of_sight(world, center, eye)
        };

        match self {
            Self::NoCreativePlayers | Self::IncludingCreativePlayers => {
                let players = world.players.load();
                players
                    .iter()
                    .filter(|player| {
                        let living = &player.living_entity;
                        // Vanilla removes a dead player from `ServerLevel.players` once
                        // `LivingEntity.tickDeath` reaches 20.
                        if living.health.load() <= 0.0 && living.death_time.load(Relaxed) >= 20 {
                            return false;
                        }
                        let mode = player.gamemode.load();
                        if mode == pumpkin_util::GameMode::Spectator
                            || (mode == pumpkin_util::GameMode::Creative
                                && *self == Self::NoCreativePlayers)
                        {
                            return false;
                        }
                        // Vanilla `Vec3i.closerThan` between block positions.
                        let pos = player.get_entity().block_pos.load().0;
                        pos.to_f64()
                            .squared_distance_to_vec(&spawner_pos.0.to_f64())
                            < required_player_range * required_player_range
                    })
                    .filter(|player| in_sight(player.eye_position()))
                    .map(|player| player.gameprofile.id)
                    .collect()
            }
            Self::Sheep => {
                let area = BoundingBox::from_block(&spawner_pos).expand(
                    required_player_range,
                    required_player_range,
                    required_player_range,
                );
                world
                    .get_entities_of_type_at_box(&area, |entity_type| {
                        entity_type.id == EntityType::SHEEP.id
                    })
                    .iter()
                    .map(|entity| entity.get_entity())
                    .filter(|entity| entity.is_alive() && in_sight(entity.get_eye_pos()))
                    .map(|entity| entity.entity_uuid)
                    .collect()
            }
        }
    }
}

/// Spawn data configuration for an entity to spawn.
#[derive(Clone, Debug)]
pub struct SpawnData {
    pub entity_type: Option<&'static EntityType>,
    pub custom_spawn_rules: Option<NbtCompound>,
    pub equipment: Option<NbtCompound>,
    pub raw_entity_nbt: Option<NbtCompound>,
}

/// Vanilla `new SpawnData()`: an empty entity tag that spawns nothing.
impl Default for SpawnData {
    fn default() -> Self {
        Self {
            entity_type: None,
            custom_spawn_rules: None,
            equipment: None,
            raw_entity_nbt: None,
        }
    }
}

impl SpawnData {
    #[must_use]
    pub const fn from_entity_type(entity_type: &'static EntityType) -> Self {
        Self {
            entity_type: Some(entity_type),
            custom_spawn_rules: None,
            equipment: None,
            raw_entity_nbt: None,
        }
    }

    #[must_use]
    pub fn from_nbt(nbt: &NbtCompound) -> Self {
        let mut entity_compound = nbt.get_compound("entity").cloned();
        if let Some(entity) = &mut entity_compound
            && let Some(id) = entity.get_string("id")
        {
            match pumpkin_util::identifier::Identifier::try_from(id) {
                Ok(id) => entity.put_string("id", id.to_string()),
                Err(_) => {
                    entity.child_tags.shift_remove("id");
                }
            }
        }
        let entity_type = entity_compound
            .as_ref()
            .and_then(|e| e.get_string("id"))
            .or_else(|| nbt.get_string("id"))
            .and_then(|id| EntityType::from_name(id.strip_prefix("minecraft:").unwrap_or(id)));

        Self {
            entity_type,
            custom_spawn_rules: nbt.get_compound("custom_spawn_rules").cloned(),
            equipment: nbt.get_compound("equipment").cloned(),
            raw_entity_nbt: entity_compound,
        }
    }

    /// Vanilla `SpawnData.getEntityToSpawn`.
    #[must_use]
    pub fn entity_to_spawn(&self) -> NbtCompound {
        let mut entity_compound = self.raw_entity_nbt.clone().unwrap_or_default();
        if let Some(entity_type) = self.entity_type {
            entity_compound.put_string("id", format!("minecraft:{}", entity_type.resource_name));
        }
        entity_compound
    }

    /// Vanilla `BaseSpawner.setEntityId`.
    pub fn set_entity_id(&mut self, entity_type: &'static EntityType) {
        self.entity_type = Some(entity_type);
        if let Some(entity) = &mut self.raw_entity_nbt {
            entity.put_string("id", format!("minecraft:{}", entity_type.resource_name));
        }
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_compound("entity", self.entity_to_spawn());
        if let Some(rules) = &self.custom_spawn_rules {
            nbt.put_compound("custom_spawn_rules", rules.clone());
        }
        if let Some(equipment) = &self.equipment {
            nbt.put_compound("equipment", equipment.clone());
        }
    }
}

#[derive(Clone, Debug)]
pub struct WeightedSpawnData {
    pub data: SpawnData,
    pub weight: i32,
}

impl WeightedSpawnData {
    /// Vanilla `SpawnData.LIST_CODEC`.
    #[must_use]
    pub fn read_list(list: &[NbtTag]) -> Vec<Self> {
        list.iter()
            .filter_map(|tag| {
                let compound = tag.extract_compound()?;
                let data = compound.get_compound("data")?;
                data.get_compound("entity")?;
                Some(Self {
                    data: SpawnData::from_nbt(data),
                    weight: compound
                        .get_numeric_int("weight")
                        .filter(|weight| *weight >= 0)?,
                })
            })
            .collect()
    }

    #[must_use]
    pub fn write_list(list: &[Self]) -> NbtTag {
        NbtTag::List(
            list.iter()
                .map(|entry| {
                    let mut data = NbtCompound::new();
                    entry.data.write_nbt(&mut data);
                    let mut compound = NbtCompound::new();
                    compound.put_compound("data", data);
                    compound.put_int("weight", entry.weight);
                    NbtTag::Compound(compound)
                })
                .collect(),
        )
    }

    /// Vanilla `WeightedList.getRandom`.
    #[must_use]
    pub fn get_random(list: &[Self]) -> Option<&SpawnData> {
        let total: i32 = list.iter().map(|entry| entry.weight).sum();
        if total <= 0 {
            return None;
        }
        let mut roll = rand::rng().random_range(0..total);
        list.iter().find_map(|entry| {
            roll -= entry.weight;
            (roll < 0).then_some(&entry.data)
        })
    }
}

#[derive(Clone, Debug)]
pub struct WeightedLootTable {
    pub data: String,
    pub weight: i32,
}

/// Trial spawner configuration for a mode (normal or ominous).
#[derive(Clone, Debug)]
pub struct TrialSpawnerConfig {
    pub spawn_range: i32,
    pub total_mobs: f32,
    pub simultaneous_mobs: f32,
    pub total_mobs_added_per_player: f32,
    pub simultaneous_mobs_added_per_player: f32,
    pub ticks_between_spawn: i32,
    pub spawn_potentials: Vec<WeightedSpawnData>,
    pub loot_tables_to_eject: Vec<WeightedLootTable>,
    pub items_to_drop_when_ominous: Option<String>,
    /// The `trial_spawner` registry id this config came from, if any.
    pub key: Option<String>,
}

impl Default for TrialSpawnerConfig {
    fn default() -> Self {
        Self {
            spawn_range: 4,
            total_mobs: 6.0,
            simultaneous_mobs: 2.0,
            total_mobs_added_per_player: 2.0,
            simultaneous_mobs_added_per_player: 1.0,
            ticks_between_spawn: 40,
            spawn_potentials: Vec::new(),
            loot_tables_to_eject: Self::DEFAULT_LOOT_TABLES_TO_EJECT
                .iter()
                .map(|loot_table| WeightedLootTable {
                    data: (*loot_table).to_string(),
                    weight: 1,
                })
                .collect(),
            items_to_drop_when_ominous: None,
            key: None,
        }
    }
}

impl From<&pumpkin_data::trial_spawner::TrialSpawnerConfigData> for TrialSpawnerConfig {
    fn from(data: &pumpkin_data::trial_spawner::TrialSpawnerConfigData) -> Self {
        let spawn_potentials = data
            .spawn_potentials
            .iter()
            .map(|sp| {
                let entity_type = EntityType::from_name(
                    sp.entity_id
                        .strip_prefix("minecraft:")
                        .unwrap_or(sp.entity_id),
                );
                let equipment = sp.equipment_loot_table.map(|loot_table| {
                    let mut cmp = NbtCompound::new();
                    cmp.put_string("loot_table", loot_table.to_string());
                    if let Some(chances) = sp.equipment_slot_drop_chances {
                        cmp.put_float("slot_drop_chances", chances);
                    }
                    cmp
                });
                let mut entity = NbtCompound::new();
                entity.put_string("id", sp.entity_id.to_string());
                if let Some(size) = sp.size {
                    entity.put_int("Size", size);
                }
                if let Some(baby) = sp.is_baby {
                    entity.put_byte("IsBaby", baby);
                }
                WeightedSpawnData {
                    data: SpawnData {
                        entity_type,
                        custom_spawn_rules: None,
                        equipment,
                        raw_entity_nbt: Some(entity),
                    },
                    weight: sp.weight,
                }
            })
            .collect();

        let loot_tables_to_eject = data
            .loot_tables_to_eject
            .iter()
            .map(|lt| WeightedLootTable {
                data: lt.loot_table.to_string(),
                weight: lt.weight,
            })
            .collect();

        Self {
            spawn_range: data.spawn_range,
            total_mobs: data.total_mobs,
            simultaneous_mobs: data.simultaneous_mobs,
            total_mobs_added_per_player: data.total_mobs_added_per_player,
            simultaneous_mobs_added_per_player: data.simultaneous_mobs_added_per_player,
            ticks_between_spawn: data.ticks_between_spawn,
            spawn_potentials,
            loot_tables_to_eject,
            items_to_drop_when_ominous: data.items_to_drop_when_ominous.map(ToString::to_string),
            key: None,
        }
    }
}

impl TrialSpawnerConfig {
    pub const DEFAULT_ITEMS_TO_DROP_WHEN_OMINOUS: &'static str =
        "minecraft:spawners/trial_chamber/items_to_drop_when_ominous";
    pub const DEFAULT_LOOT_TABLES_TO_EJECT: [&'static str; 2] = [
        "minecraft:spawners/trial_chamber/consumables",
        "minecraft:spawners/trial_chamber/key",
    ];
    pub const TICKS_BETWEEN_ITEM_SPAWNERS: i64 = 160;

    /// Looks up a `trial_spawner` registry entry by id.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        let config = pumpkin_data::trial_spawner::get_trial_spawner_config(key)?;
        Some(Self {
            key: Some(if key.contains(':') {
                key.to_owned()
            } else {
                format!("minecraft:{key}")
            }),
            ..Self::from(config)
        })
    }

    #[must_use]
    pub fn calculate_target_total_mobs(&self, additional_players: i32) -> i32 {
        let additional = self.total_mobs_added_per_player * additional_players as f32;
        (self.total_mobs + additional).floor() as i32
    }

    #[must_use]
    pub fn calculate_target_simultaneous_mobs(&self, additional_players: i32) -> i32 {
        let additional = self.simultaneous_mobs_added_per_player * additional_players as f32;
        (self.simultaneous_mobs + additional).floor() as i32
    }

    #[must_use]
    pub fn with_spawning(&self, entity_type: &'static EntityType) -> Self {
        let mut clone = self.clone();
        clone.key = None;
        clone.spawn_potentials = vec![WeightedSpawnData {
            data: SpawnData::from_entity_type(entity_type),
            weight: 1,
        }];
        clone
    }

    #[must_use]
    pub fn pick_spawn_data(&self) -> Option<SpawnData> {
        if self.spawn_potentials.is_empty() {
            return Some(SpawnData::default());
        }
        let total_weight: i32 = self.spawn_potentials.iter().map(|p| p.weight.max(1)).sum();
        if total_weight <= 0 {
            return self.spawn_potentials.first().map(|p| p.data.clone());
        }
        let mut roll = rand::rng().random_range(0..total_weight);
        for potential in &self.spawn_potentials {
            let weight = potential.weight.max(1);
            if roll < weight {
                return Some(potential.data.clone());
            }
            roll -= weight;
        }
        self.spawn_potentials.first().map(|p| p.data.clone())
    }

    #[must_use]
    pub fn pick_loot_table(&self) -> Option<String> {
        if self.loot_tables_to_eject.is_empty() {
            return None;
        }
        let total_weight: i32 = self
            .loot_tables_to_eject
            .iter()
            .map(|p| p.weight.max(1))
            .sum();
        if total_weight <= 0 {
            return self.loot_tables_to_eject.first().map(|p| p.data.clone());
        }
        let mut roll = rand::rng().random_range(0..total_weight);
        for loot in &self.loot_tables_to_eject {
            let weight = loot.weight.max(1);
            if roll < weight {
                return Some(loot.data.clone());
            }
            roll -= weight;
        }
        self.loot_tables_to_eject.first().map(|p| p.data.clone())
    }

    #[must_use]
    pub fn from_nbt(nbt: &NbtCompound) -> Self {
        let mut cfg = Self::default();

        if let Some(v) = nbt.get_int("spawn_range") {
            cfg.spawn_range = v;
        }
        if let Some(v) = nbt
            .get_float("total_mobs")
            .or_else(|| nbt.get_double("total_mobs").map(|d| d as f32))
            .or_else(|| nbt.get_int("total_mobs").map(|i| i as f32))
        {
            cfg.total_mobs = v;
        }
        if let Some(v) = nbt
            .get_float("simultaneous_mobs")
            .or_else(|| nbt.get_double("simultaneous_mobs").map(|d| d as f32))
            .or_else(|| nbt.get_int("simultaneous_mobs").map(|i| i as f32))
        {
            cfg.simultaneous_mobs = v;
        }
        if let Some(v) = nbt
            .get_float("total_mobs_added_per_player")
            .or_else(|| {
                nbt.get_double("total_mobs_added_per_player")
                    .map(|d| d as f32)
            })
            .or_else(|| nbt.get_int("total_mobs_added_per_player").map(|i| i as f32))
        {
            cfg.total_mobs_added_per_player = v;
        }
        if let Some(v) = nbt
            .get_float("simultaneous_mobs_added_per_player")
            .or_else(|| {
                nbt.get_double("simultaneous_mobs_added_per_player")
                    .map(|d| d as f32)
            })
            .or_else(|| {
                nbt.get_int("simultaneous_mobs_added_per_player")
                    .map(|i| i as f32)
            })
        {
            cfg.simultaneous_mobs_added_per_player = v;
        }
        if let Some(v) = nbt.get_int("ticks_between_spawn") {
            cfg.ticks_between_spawn = v;
        }

        if let Some(list) = nbt.get_list("spawn_potentials") {
            let potentials: Vec<WeightedSpawnData> = list
                .iter()
                .filter_map(|tag| {
                    let compound = tag.extract_compound()?;
                    let data_compound = compound.get_compound("data")?;
                    let weight = compound.get_int("weight").unwrap_or(1);
                    Some(WeightedSpawnData {
                        data: SpawnData::from_nbt(data_compound),
                        weight,
                    })
                })
                .collect();
            if !potentials.is_empty() {
                cfg.spawn_potentials = potentials;
            }
        }

        if let Some(list) = nbt.get_list("loot_tables_to_eject") {
            cfg.loot_tables_to_eject = list
                .iter()
                .filter_map(|tag| {
                    let compound = tag.extract_compound()?;
                    let data = compound.get_string("data")?.to_string();
                    let weight = compound.get_int("weight").unwrap_or(1);
                    Some(WeightedLootTable { data, weight })
                })
                .collect();
        }

        if let Some(drop) = nbt.get_string("items_to_drop_when_ominous") {
            cfg.items_to_drop_when_ominous = Some(drop.to_string());
        }

        cfg
    }

    /// Vanilla `TrialSpawnerConfig.DIRECT_CODEC`.
    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        let default = Self::default();
        if self.spawn_range != default.spawn_range {
            nbt.put_int("spawn_range", self.spawn_range);
        }
        for (key, value, default) in [
            ("total_mobs", self.total_mobs, default.total_mobs),
            (
                "simultaneous_mobs",
                self.simultaneous_mobs,
                default.simultaneous_mobs,
            ),
            (
                "total_mobs_added_per_player",
                self.total_mobs_added_per_player,
                default.total_mobs_added_per_player,
            ),
            (
                "simultaneous_mobs_added_per_player",
                self.simultaneous_mobs_added_per_player,
                default.simultaneous_mobs_added_per_player,
            ),
        ] {
            if value.to_bits() != default.to_bits() {
                nbt.put_float(key, value);
            }
        }
        if self.ticks_between_spawn != default.ticks_between_spawn {
            nbt.put_int("ticks_between_spawn", self.ticks_between_spawn);
        }
        if self.spawn_potentials.is_empty() {
            self.write_loot_nbt(nbt, &default);
            return;
        }

        let mut potentials_list = Vec::new();
        for pot in &self.spawn_potentials {
            let mut pot_cmp = NbtCompound::new();
            pot_cmp.put_int("weight", pot.weight);
            let mut data_cmp = NbtCompound::new();
            pot.data.write_nbt(&mut data_cmp);
            pot_cmp.put_compound("data", data_cmp);
            potentials_list.push(NbtTag::Compound(pot_cmp));
        }
        nbt.put("spawn_potentials", NbtTag::List(potentials_list));
        self.write_loot_nbt(nbt, &default);
    }

    fn write_loot_nbt(&self, nbt: &mut NbtCompound, default: &Self) {
        let is_default_loot = self
            .loot_tables_to_eject
            .iter()
            .map(|loot| (&loot.data, loot.weight))
            .eq(default
                .loot_tables_to_eject
                .iter()
                .map(|loot| (&loot.data, loot.weight)));
        if !is_default_loot {
            let mut loot_list = Vec::new();
            for loot in &self.loot_tables_to_eject {
                let mut loot_cmp = NbtCompound::new();
                loot_cmp.put_string("data", loot.data.clone());
                loot_cmp.put_int("weight", loot.weight);
                loot_list.push(NbtTag::Compound(loot_cmp));
            }
            nbt.put("loot_tables_to_eject", NbtTag::List(loot_list));
        }

        if let Some(drop) = &self.items_to_drop_when_ominous
            && drop != Self::DEFAULT_ITEMS_TO_DROP_WHEN_OMINOUS
        {
            nbt.put_string("items_to_drop_when_ominous", drop.clone());
        }
    }
}

/// Combined normal and ominous configuration with shared range and cooldown parameters.
#[derive(Clone, Debug)]
pub struct TrialSpawnerFullConfig {
    pub normal: TrialSpawnerConfig,
    pub ominous: TrialSpawnerConfig,
    pub target_cooldown_length: i64,
    pub required_player_range: i32,
}

impl Default for TrialSpawnerFullConfig {
    fn default() -> Self {
        Self {
            normal: TrialSpawnerConfig::default(),
            ominous: TrialSpawnerConfig::default(),
            target_cooldown_length: 36000,
            required_player_range: 14,
        }
    }
}

impl TrialSpawnerFullConfig {
    #[must_use]
    pub const fn active(&self, is_ominous: bool) -> &TrialSpawnerConfig {
        if is_ominous {
            &self.ominous
        } else {
            &self.normal
        }
    }

    #[must_use]
    pub fn from_key(key: &pumpkin_data::trial_spawner::TrialSpawnerKey) -> Self {
        Self {
            normal: TrialSpawnerConfig {
                key: Some(format!("minecraft:{}/normal", key.name())),
                ..TrialSpawnerConfig::from(key.normal_config())
            },
            ominous: TrialSpawnerConfig {
                key: Some(format!("minecraft:{}/ominous", key.name())),
                ..TrialSpawnerConfig::from(key.ominous_config())
            },
            target_cooldown_length: 36000,
            required_player_range: 14,
        }
    }

    #[must_use]
    pub fn override_entity(&self, entity_type: &'static EntityType) -> Self {
        Self {
            normal: self.normal.with_spawning(entity_type),
            ominous: self.ominous.with_spawning(entity_type),
            target_cooldown_length: self.target_cooldown_length,
            required_player_range: self.required_player_range,
        }
    }

    #[must_use]
    pub fn from_nbt(nbt: &NbtCompound) -> Self {
        if let Some(key_str) = nbt.get_string("key").or_else(|| nbt.get_string("config"))
            && let Some(trial_key) = TrialSpawnerKey::from_name(key_str)
        {
            return Self::from_key(&trial_key);
        }

        let normal = nbt
            .get_compound("normal_config")
            .map(TrialSpawnerConfig::from_nbt)
            .or_else(|| {
                nbt.get_string("normal_config")
                    .and_then(TrialSpawnerConfig::from_key)
            })
            .unwrap_or_default();
        let ominous = nbt
            .get_compound("ominous_config")
            .map(TrialSpawnerConfig::from_nbt)
            .or_else(|| {
                nbt.get_string("ominous_config")
                    .and_then(TrialSpawnerConfig::from_key)
            })
            .unwrap_or_default();

        let target_cooldown_length = nbt
            .get_long("target_cooldown_length")
            .or_else(|| nbt.get_int("target_cooldown_length").map(i64::from))
            .unwrap_or(36000);

        let required_player_range = nbt.get_int("required_player_range").unwrap_or(14);

        Self {
            normal,
            ominous,
            target_cooldown_length,
            required_player_range,
        }
    }

    /// Vanilla `TrialSpawner.FullConfig.MAP_CODEC`.
    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        for (key, config) in [
            ("normal_config", &self.normal),
            ("ominous_config", &self.ominous),
        ] {
            if let Some(id) = &config.key {
                nbt.put_string(key, id.clone());
                continue;
            }
            let mut config_nbt = NbtCompound::new();
            config.write_nbt(&mut config_nbt);
            if !config_nbt.child_tags.is_empty() {
                nbt.put_compound(key, config_nbt);
            }
        }
        if self.target_cooldown_length != TrialSpawner::DEFAULT_TARGET_COOLDOWN_LENGTH {
            nbt.put_int("target_cooldown_length", self.target_cooldown_length as i32);
        }
        if self.required_player_range != TrialSpawner::DEFAULT_PLAYER_SCAN_RANGE {
            nbt.put_int("required_player_range", self.required_player_range);
        }
    }
}

#[derive(Clone, Default)]
struct DispensingCache(Option<Vec<(ItemStack, i32)>>);

impl std::fmt::Debug for DispensingCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("DispensingCache")
            .field(&self.0.as_ref().map(Vec::len))
            .finish()
    }
}

/// Dynamic state data tracking current progress of a trial spawner.
#[derive(Clone, Debug, Default)]
pub struct TrialSpawnerStateData {
    pub detected_players: FxHashSet<Uuid>,
    pub current_mobs: FxHashSet<Uuid>,
    pub cooldown_ends_at: i64,
    pub next_mob_spawns_at: i64,
    pub total_mobs_spawned: i32,
    pub next_spawn_data: Option<SpawnData>,
    pub ejecting_loot_table: Option<String>,
    /// Stands in for vanilla's never-reset `displayEntity`.
    display_entity: Option<&'static EntityType>,
    dispensing: DispensingCache,
    /// Set by vanilla `markUpdated` call sites.
    pending_update: bool,
}

impl TrialSpawnerStateData {
    const DELAY_BETWEEN_PLAYER_SCANS: i64 = 20;
    const TRIAL_OMEN_PER_BAD_OMEN_LEVEL: i32 = 18000;

    pub fn reset(&mut self) {
        self.current_mobs.clear();
        self.next_spawn_data = None;
        self.reset_statistics();
    }

    pub fn reset_statistics(&mut self) {
        self.detected_players.clear();
        self.total_mobs_spawned = 0;
        self.next_mob_spawns_at = 0;
        self.cooldown_ends_at = 0;
    }

    #[must_use]
    pub fn has_finished_spawning_all_mobs(
        &self,
        config: &TrialSpawnerConfig,
        additional_players: i32,
    ) -> bool {
        self.total_mobs_spawned >= config.calculate_target_total_mobs(additional_players)
    }

    #[must_use]
    pub fn have_all_current_mobs_died(&self) -> bool {
        self.current_mobs.is_empty()
    }

    #[must_use]
    pub fn is_ready_to_spawn_next_mob(
        &self,
        game_time: i64,
        config: &TrialSpawnerConfig,
        additional_players: i32,
    ) -> bool {
        game_time >= self.next_mob_spawns_at
            && (self.current_mobs.len() as i32)
                < config.calculate_target_simultaneous_mobs(additional_players)
    }

    #[must_use]
    pub fn count_additional_players(&self) -> i32 {
        self.detected_players.len().saturating_sub(1) as i32
    }

    /// Vanilla `resetAfterBecomingOminous`.
    pub fn reset_after_becoming_ominous(
        &mut self,
        ominous_config: &TrialSpawnerConfig,
        world: &World,
        game_time: i64,
    ) {
        for &id in &self.current_mobs {
            if let Some(entity) = world.get_entity_by_uuid(id) {
                world.sync_world_event(
                    WorldEvent::ParticlesTrialSpawnerSpawnMobAt,
                    entity.get_entity().block_pos.load(),
                    TrialSpawnerFlameParticle::Normal.encode(),
                );
                if let Some(mob) = entity.get_mob() {
                    mob.get_mob_entity().drop_preserved_equipment();
                }
                world.remove_entity(entity.as_ref());
            }
        }
        if !ominous_config.spawn_potentials.is_empty() {
            self.next_spawn_data = None;
        }
        self.total_mobs_spawned = 0;
        self.current_mobs.clear();
        self.next_mob_spawns_at = game_time + i64::from(ominous_config.ticks_between_spawn);
        self.pending_update = true;
        self.cooldown_ends_at = game_time + TrialSpawnerConfig::TICKS_BETWEEN_ITEM_SPAWNERS;
    }

    /// Vanilla `isReadyToOpenShutter`, float comparison included.
    #[must_use]
    pub fn is_ready_to_open_shutter(
        &self,
        game_time: i64,
        delay_before_open: f32,
        target_cooldown_length: i64,
    ) -> bool {
        let cooldown_started_at = self.cooldown_ends_at - target_cooldown_length;
        game_time as f32 >= cooldown_started_at as f32 + delay_before_open
    }

    /// Vanilla `isReadyToEjectItems`, float modulo included.
    #[must_use]
    pub fn is_ready_to_eject_items(
        &self,
        game_time: i64,
        time_between_ejections: f32,
        target_cooldown_length: i64,
    ) -> bool {
        let cooldown_started_at = self.cooldown_ends_at - target_cooldown_length;
        ((game_time - cooldown_started_at) as f32 % time_between_ejections) == 0.0
    }

    #[must_use]
    pub const fn is_cooldown_finished(&self, game_time: i64) -> bool {
        game_time >= self.cooldown_ends_at
    }

    /// Vanilla `getOrCreateDisplayEntity` for a state with a spinning mob.
    fn get_or_create_display_entity(
        &mut self,
        config: &TrialSpawnerConfig,
    ) -> Option<&'static EntityType> {
        if self.display_entity.is_none() {
            self.display_entity = self
                .get_or_create_next_spawn_data(config)
                .and_then(|data| data.entity_type);
        }
        self.display_entity
    }

    pub fn get_dispensing_items(
        &mut self,
        world: &Arc<World>,
        config: &TrialSpawnerConfig,
        pos: BlockPos,
    ) -> &[(ItemStack, i32)] {
        if self.dispensing.0.is_none() {
            let key = config
                .items_to_drop_when_ominous
                .as_deref()
                .unwrap_or(TrialSpawnerConfig::DEFAULT_ITEMS_TO_DROP_WHEN_OMINOUS);
            let mut entries = Vec::new();
            if let Some(loot_table) = world.get_loot_table(key) {
                let low_res = BlockPos::new(
                    (pos.0.x as f32 / 30.0).floor() as i32,
                    (pos.0.y as f32 / 20.0).floor() as i32,
                    (pos.0.z as f32 / 30.0).floor() as i32,
                );
                let seed = (world.level.seed.0 as i64).wrapping_add(low_res.as_long());
                let drops = loot_table.generate_loot_with_context(
                    crate::world::loot::optional_seed(seed),
                    &crate::world::loot::LootContextParameters {
                        world: Some(world),
                        ..Default::default()
                    },
                );
                for drop in drops {
                    if !drop.is_empty() {
                        let weight = i32::from(drop.item_count).max(1);
                        entries.push((drop.copy_with_count(1), weight));
                    }
                }
            }
            self.dispensing.0 = Some(entries);
        }
        self.dispensing.0.as_deref().unwrap_or(&[])
    }

    /// Vanilla `hasMobToSpawn`, which also picks the next spawn data.
    pub fn has_mob_to_spawn(&mut self, config: &TrialSpawnerConfig) -> bool {
        self.get_or_create_next_spawn_data(config)
            .and_then(|d| d.entity_type)
            .is_some()
            || !config.spawn_potentials.is_empty()
    }

    pub fn get_or_create_next_spawn_data(
        &mut self,
        config: &TrialSpawnerConfig,
    ) -> Option<&SpawnData> {
        if self.next_spawn_data.is_none() {
            self.next_spawn_data = config.pick_spawn_data();
            self.pending_update = true;
        }
        self.next_spawn_data.as_ref()
    }

    #[must_use]
    pub fn from_nbt(nbt: &NbtCompound) -> Self {
        let mut data = Self::default();

        let read_uuid_list = |name: &str| -> FxHashSet<Uuid> {
            let mut set = FxHashSet::default();
            if let Some(list) = nbt.get_list(name) {
                for tag in list {
                    match tag {
                        NbtTag::IntArray(arr) if arr.len() == 4 => {
                            let value = ((arr[0] as u128) << 96)
                                | (((arr[1] as u32) as u128) << 64)
                                | (((arr[2] as u32) as u128) << 32)
                                | ((arr[3] as u32) as u128);
                            set.insert(Uuid::from_u128(value));
                        }
                        NbtTag::String(s) => {
                            if let Ok(uuid) = Uuid::parse_str(s) {
                                set.insert(uuid);
                            }
                        }
                        _ => {}
                    }
                }
            }
            set
        };

        data.detected_players = read_uuid_list("registered_players");
        data.current_mobs = read_uuid_list("current_mobs");

        if let Some(v) = nbt
            .get_long("cooldown_ends_at")
            .or_else(|| nbt.get_int("cooldown_ends_at").map(i64::from))
        {
            data.cooldown_ends_at = v;
        }

        if let Some(v) = nbt
            .get_long("next_mob_spawns_at")
            .or_else(|| nbt.get_int("next_mob_spawns_at").map(i64::from))
        {
            data.next_mob_spawns_at = v;
        }

        if let Some(v) = nbt.get_int("total_mobs_spawned") {
            data.total_mobs_spawned = v;
        }

        if let Some(spawn_data_cmp) = nbt.get_compound("spawn_data") {
            data.next_spawn_data = Some(SpawnData::from_nbt(spawn_data_cmp));
        }

        if let Some(loot) = nbt.get_string("ejecting_loot_table") {
            data.ejecting_loot_table = Some(loot.to_string());
        }

        data
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        let write_uuid_list = |set: &FxHashSet<Uuid>| -> Vec<NbtTag> {
            set.iter()
                .map(|u| {
                    let value = u.as_u128();
                    NbtTag::IntArray(vec![
                        (value >> 96) as i32,
                        ((value >> 64) & 0xFFFF_FFFF) as i32,
                        ((value >> 32) & 0xFFFF_FFFF) as i32,
                        (value & 0xFFFF_FFFF) as i32,
                    ])
                })
                .collect()
        };

        if !self.detected_players.is_empty() {
            nbt.put(
                "registered_players",
                NbtTag::List(write_uuid_list(&self.detected_players)),
            );
        }
        if !self.current_mobs.is_empty() {
            nbt.put(
                "current_mobs",
                NbtTag::List(write_uuid_list(&self.current_mobs)),
            );
        }
        if self.cooldown_ends_at != 0 {
            nbt.put_long("cooldown_ends_at", self.cooldown_ends_at);
        }
        if self.next_mob_spawns_at != 0 {
            nbt.put_long("next_mob_spawns_at", self.next_mob_spawns_at);
        }
        if self.total_mobs_spawned != 0 {
            nbt.put_int("total_mobs_spawned", self.total_mobs_spawned);
        }

        if let Some(spawn_data) = &self.next_spawn_data {
            let mut spawn_cmp = NbtCompound::new();
            spawn_data.write_nbt(&mut spawn_cmp);
            nbt.put_compound("spawn_data", spawn_cmp);
        }

        if let Some(loot) = &self.ejecting_loot_table {
            nbt.put_string("ejecting_loot_table", loot.clone());
        }
    }
}

pub(crate) struct TrialSpawnerSpawn {
    pub(crate) entity: Arc<dyn EntityBase>,
    position: BlockPos,
}

/// Core Trial Spawner engine and state machine logic.
#[derive(Default)]
pub struct TrialSpawner {
    pub data: TrialSpawnerStateData,
    pub config: TrialSpawnerFullConfig,
    pub player_detector: PlayerDetector,
    pub override_peaceful_and_mob_spawn_rule: bool,
    pub is_ominous: bool,
}

impl TrialSpawner {
    pub const DETECT_PLAYER_SPAWN_BUFFER: i64 = 40;
    pub const DEFAULT_TARGET_COOLDOWN_LENGTH: i64 = 36000;
    pub const DEFAULT_PLAYER_SCAN_RANGE: i32 = 14;
    pub const MAX_MOB_TRACKING_DISTANCE: f64 = 47.0;
    pub const MAX_MOB_TRACKING_DISTANCE_SQR: f64 = 47.0 * 47.0;
    pub const SPAWNING_AMBIENT_SOUND_CHANCE: f32 = 0.02;
    /// Vanilla `TrialSpawnerState.DELAY_BEFORE_EJECT_AFTER_KILLING_LAST_MOB`.
    const DELAY_BEFORE_EJECT_AFTER_KILLING_LAST_MOB: f32 = 40.0;
    /// Vanilla `TrialSpawnerState.TIME_BETWEEN_EACH_EJECTION`.
    const TIME_BETWEEN_EACH_EJECTION: f32 = 30.0;

    #[must_use]
    pub fn new(config: TrialSpawnerFullConfig, player_detector: PlayerDetector) -> Self {
        Self {
            data: TrialSpawnerStateData::default(),
            config,
            player_detector,
            override_peaceful_and_mob_spawn_rule: false,
            is_ominous: false,
        }
    }

    #[must_use]
    pub const fn active_config(&self) -> &TrialSpawnerConfig {
        self.config.active(self.is_ominous)
    }

    #[must_use]
    pub const fn normal_config(&self) -> &TrialSpawnerConfig {
        &self.config.normal
    }

    #[must_use]
    pub const fn ominous_config(&self) -> &TrialSpawnerConfig {
        &self.config.ominous
    }

    pub fn load(&mut self, nbt: &NbtCompound) {
        if let Some(spawner_data_cmp) = nbt.get_compound("spawner_data") {
            self.data = TrialSpawnerStateData::from_nbt(spawner_data_cmp);
        } else {
            self.data = TrialSpawnerStateData::from_nbt(nbt);
        }
        self.config = TrialSpawnerFullConfig::from_nbt(nbt);
    }

    pub fn store(&self, nbt: &mut NbtCompound) {
        self.data.write_nbt(nbt);
        self.config.write_nbt(nbt);
    }

    pub fn apply_ominous(&mut self, world: &Arc<World>, spawner_pos: BlockPos, game_time: i64) {
        self.set_ominous(world, spawner_pos, true);
        world.sync_world_event(
            WorldEvent::ParticlesTrialSpawnerBecomeOminous,
            spawner_pos,
            1,
        );
        self.is_ominous = true;
        self.data
            .reset_after_becoming_ominous(&self.config.ominous, world, game_time);
    }

    /// Vanilla `TrialSpawnerStateData.tryDetectPlayers`.
    pub fn try_detect_players(
        &mut self,
        world: &Arc<World>,
        pos: BlockPos,
        tick_start_state: TrialSpawnerState,
        game_time: i64,
    ) {
        let is_throttled = pos.as_long().wrapping_add(game_time)
            % TrialSpawnerStateData::DELAY_BETWEEN_PLAYER_SCANS
            != 0;
        if is_throttled || (tick_start_state == TrialSpawnerState::Cooldown && self.is_ominous) {
            return;
        }

        let range = f64::from(self.config.required_player_range);
        let in_line_of_sight_players = self.player_detector.detect(world, pos, range, true);
        let became_ominous = if !self.is_ominous
            && let Some((player, effect)) =
                Self::find_player_with_ominous_effect(world, &in_line_of_sight_players)
        {
            if effect == &StatusEffect::BAD_OMEN {
                Self::transform_bad_omen_into_trial_omen(&player);
            }
            world.sync_world_event(
                WorldEvent::ParticlesTrialSpawnerBecomeOminous,
                BlockPos::floored_v(player.eye_position()),
                0,
            );
            self.apply_ominous(world, pos, game_time);
            true
        } else {
            false
        };

        if tick_start_state != TrialSpawnerState::Cooldown || became_ominous {
            let found_players = if self.data.detected_players.is_empty() {
                in_line_of_sight_players
            } else {
                self.player_detector.detect(world, pos, range, false)
            };
            let detected_before = self.data.detected_players.len();
            self.data.detected_players.extend(found_players);
            if self.data.detected_players.len() != detected_before {
                self.data.next_mob_spawns_at = self
                    .data
                    .next_mob_spawns_at
                    .max(game_time + Self::DETECT_PLAYER_SPAWN_BUFFER);
                if !became_ominous {
                    let event = if self.is_ominous {
                        WorldEvent::ParticlesTrialSpawnerDetectPlayerOminous
                    } else {
                        WorldEvent::ParticlesTrialSpawnerDetectPlayer
                    };
                    world.sync_world_event(event, pos, self.data.detected_players.len() as i32);
                }
            }
        }
    }

    /// Vanilla `findPlayerWithOminousEffect`.
    fn find_player_with_ominous_effect(
        world: &World,
        in_line_of_sight_players: &[Uuid],
    ) -> Option<(Arc<Player>, &'static StatusEffect)> {
        let mut player_with_bad_omen = None;
        for &uuid in in_line_of_sight_players {
            if let Some(player) = world.get_player_by_uuid(uuid) {
                if player.has_effect(&StatusEffect::TRIAL_OMEN) {
                    return Some((player, &StatusEffect::TRIAL_OMEN));
                }
                if player.has_effect(&StatusEffect::BAD_OMEN) {
                    player_with_bad_omen = Some(player);
                }
            }
        }
        player_with_bad_omen.map(|player| (player, &StatusEffect::BAD_OMEN))
    }

    fn transform_bad_omen_into_trial_omen(player: &Player) {
        if let Some(bad_omen) = player.get_effect(&StatusEffect::BAD_OMEN) {
            let amplifier = i32::from(bad_omen.amplifier) + 1;
            player.remove_effect(&StatusEffect::BAD_OMEN);
            player.add_effect(Effect {
                effect_type: &StatusEffect::TRIAL_OMEN,
                duration: TrialSpawnerStateData::TRIAL_OMEN_PER_BAD_OMEN_LEVEL * amplifier,
                amplifier: 0,
                ambient: false,
                show_particles: true,
                show_icon: true,
                blend: true,
            });
        }
    }

    pub fn remove_ominous(&mut self, world: &Arc<World>, spawner_pos: BlockPos) {
        self.set_ominous(world, spawner_pos, false);
        self.is_ominous = false;
    }

    #[must_use]
    pub const fn is_ominous(&self) -> bool {
        self.is_ominous
    }

    #[must_use]
    pub const fn target_cooldown_length(&self) -> i64 {
        self.config.target_cooldown_length
    }

    #[must_use]
    pub const fn required_player_range(&self) -> i32 {
        self.config.required_player_range
    }

    pub fn get_state(&self, world: &World, spawner_pos: BlockPos) -> TrialSpawnerState {
        let block_id = world.get_block_state_id(&spawner_pos);
        let block = world.get_block(&spawner_pos);
        if block.id == pumpkin_data::BlockId::TRIAL_SPAWNER {
            TrialSpawnerLikeProperties::from_state_id(block_id).trial_spawner_state
        } else {
            TrialSpawnerState::Inactive
        }
    }

    pub fn set_state(&self, world: &Arc<World>, spawner_pos: BlockPos, state: TrialSpawnerState) {
        let block_id = world.get_block_state_id(&spawner_pos);
        let block = world.get_block(&spawner_pos);
        if block.id == pumpkin_data::BlockId::TRIAL_SPAWNER {
            let mut props = TrialSpawnerLikeProperties::from_state_id(block_id);
            if props.trial_spawner_state != state {
                props.trial_spawner_state = state;
                world.set_block_state(
                    &spawner_pos,
                    props.to_state_id(block),
                    pumpkin_world::world::BlockFlags::NOTIFY_ALL,
                );
            }
        }
    }

    pub fn set_ominous(&self, world: &Arc<World>, spawner_pos: BlockPos, ominous: bool) {
        let block_id = world.get_block_state_id(&spawner_pos);
        let block = world.get_block(&spawner_pos);
        if block.id == pumpkin_data::BlockId::TRIAL_SPAWNER {
            let mut props = TrialSpawnerLikeProperties::from_state_id(block_id);
            if props.ominous != ominous {
                props.ominous = ominous;
                world.set_block_state(
                    &spawner_pos,
                    props.to_state_id(block),
                    pumpkin_world::world::BlockFlags::NOTIFY_ALL,
                );
            }
        }
    }

    #[must_use]
    pub fn can_spawn_in_level(&self, world: &World) -> bool {
        let level_info = world.level_info.load();
        if !level_info.game_rules.spawner_blocks_work {
            return false;
        }
        if self.override_peaceful_and_mob_spawn_rule {
            return true;
        }
        if level_info.difficulty == Difficulty::Peaceful {
            return false;
        }
        level_info.game_rules.spawn_mobs
    }

    pub(crate) fn spawn_mob(
        &mut self,
        world: &Arc<World>,
        spawner_pos: BlockPos,
    ) -> Option<TrialSpawnerSpawn> {
        let active_cfg = if self.is_ominous {
            &self.config.ominous
        } else {
            &self.config.normal
        };
        let spawn_range = active_cfg.spawn_range;
        let spawn_data = self.data.get_or_create_next_spawn_data(active_cfg)?.clone();
        let entity_type = spawn_data.entity_type?;
        let entity_tag = spawn_data.entity_to_spawn();
        let mut rng = rand::rng();
        let spawn_pos = spawn_position(&entity_tag, spawner_pos, spawn_range, &mut rng);
        let spawn_block_pos = BlockPos::floored_v(spawn_pos);
        let spawn_box = entity_type.get_spawn_bounding_box(spawn_pos.x, spawn_pos.y, spawn_pos.z);
        if !World::is_valid(spawn_block_pos)
            || !world.is_space_empty(spawn_box)
            || !world.no_entity_collision(None, spawn_box)
            || !Self::in_line_of_sight(world, spawner_pos.to_centered_f64(), spawn_pos)
        {
            return None;
        }
        if !crate::entity::r#type::check_spawn_rules(
            entity_type,
            world.as_ref(),
            &spawn_block_pos,
            world.is_thundering(),
            EntitySpawnReason::TrialSpawner,
        ) {
            return None;
        }
        if let Some(rules) = &spawn_data.custom_spawn_rules
            && !custom_spawn_rules_allow(rules, world, &spawn_block_pos)
        {
            return None;
        }

        let entity = crate::entity::r#type::load_entity(entity_type, spawn_pos, &entity_tag, world);
        let base = entity.get_entity();
        for loaded in self_and_passengers(&entity) {
            let loaded = loaded.get_entity();
            loaded.set_pos(spawn_pos);
            loaded.set_rotation(rng.random::<f32>() * 360.0, 0.0);
        }
        if let Some(mob) = entity.get_mob() {
            if !mob.check_spawn_obstruction(world.as_ref()) {
                return None;
            }
            let has_no_configuration =
                entity_tag.child_tags.len() == 1 && entity_tag.get_string("id").is_some();
            if has_no_configuration {
                finalize_spawn(&entity, world, EntitySpawnReason::TrialSpawner, None);
            }
            let mob_entity = mob.get_mob_entity();
            mob_entity.set_persistence_required();
            if let Some(equipment) = &spawn_data.equipment {
                mob_entity.equip_from_table(entity.as_ref(), equipment);
            }
        }

        let mut event =
            crate::plugin::api::events::entity::trial_spawner_spawn::TrialSpawnerSpawnEvent::new(
                base.entity_id,
                spawner_pos,
            );
        if let Some(server) = world.server.upgrade() {
            event = server.plugin_manager.fire_blocking(&server, event);
        }
        if event.cancelled || !try_add_fresh_entity_with_passengers(world, &entity) {
            return None;
        }

        let flame_data = i32::from(self.is_ominous);
        world.sync_world_event(
            WorldEvent::ParticlesTrialSpawnerSpawn,
            spawner_pos,
            flame_data,
        );
        world.sync_world_event(
            WorldEvent::ParticlesTrialSpawnerSpawnMobAt,
            spawn_block_pos,
            flame_data,
        );
        Some(TrialSpawnerSpawn {
            entity,
            position: spawn_block_pos,
        })
    }

    fn in_line_of_sight(world: &World, origin: Vector3<f64>, dest: Vector3<f64>) -> bool {
        let hit = world.clip(&pumpkin_world::clip::ClipContext::new(
            dest,
            origin,
            pumpkin_world::clip::ClipBlock::Visual,
            pumpkin_world::clip::ClipFluid::None,
        ));
        let origin_block = BlockPos::floored(origin.x, origin.y, origin.z);
        hit.is_miss || hit.block_pos == origin_block
    }

    fn spawn_ominous_item_spawner(
        &mut self,
        world: &Arc<World>,
        spawner_pos: BlockPos,
        game_time: i64,
    ) {
        let config = self.active_config().clone();
        let dispensing = self.data.get_dispensing_items(world, &config, spawner_pos);
        let total_weight: i32 = dispensing.iter().map(|(_, w)| *w).sum();
        if total_weight <= 0 {
            return;
        }

        let mut rng = rand::rng();
        let mut roll = rng.random_range(0..total_weight);
        let mut chosen = None;
        for (stack, weight) in dispensing {
            if roll < *weight {
                chosen = Some(stack.clone());
                break;
            }
            roll -= *weight;
        }
        let Some(item_to_dispense) = chosen.filter(|s| !s.is_empty()) else {
            return;
        };

        if game_time < self.data.cooldown_ends_at {
            return;
        }

        let Some(pos) = self.calculate_position_to_spawn_spawner(world, spawner_pos) else {
            return;
        };

        let item_spawner = crate::entity::ominous_item_spawner::OminousItemSpawnerEntity::create(
            world.clone(),
            pos,
            item_to_dispense,
        );
        world.spawn_entity(item_spawner);

        let pitch = (rng.random::<f32>() - rng.random::<f32>()).mul_add(0.2, 1.0);
        let sound_pos = BlockPos::floored_v(pos).to_centered_f64();
        world.play_sound_fine(
            Sound::BlockTrialSpawnerSpawnItemBegin,
            SoundCategory::Blocks,
            &sound_pos,
            1.0,
            pitch,
        );
        self.data.cooldown_ends_at = game_time + TrialSpawnerConfig::TICKS_BETWEEN_ITEM_SPAWNERS;
    }

    fn calculate_position_to_spawn_spawner(
        &self,
        world: &Arc<World>,
        spawner_pos: BlockPos,
    ) -> Option<Vector3<f64>> {
        let center = spawner_pos.to_centered_f64();
        let max_dist_sq = f64::from(self.config.required_player_range.pow(2));

        let nearby_players: Vec<(Vector3<f64>, f32)> = self
            .data
            .detected_players
            .iter()
            .filter_map(|&uuid| {
                let player = world.get_player_by_uuid(uuid)?;
                let mode = player.gamemode.load();
                if mode == pumpkin_util::GameMode::Creative
                    || mode == pumpkin_util::GameMode::Spectator
                {
                    return None;
                }
                let ent = player.get_entity();
                let pos = ent.pos.load();
                (ent.is_alive() && pos.squared_distance_to_vec(&center) <= max_dist_sq)
                    .then_some((pos, ent.height()))
            })
            .collect();
        if nearby_players.is_empty() {
            return None;
        }

        let nearby_mobs: Vec<(Vector3<f64>, f32)> = self
            .data
            .current_mobs
            .iter()
            .filter_map(|&uuid| {
                let entity = world.get_entity_by_uuid(uuid)?;
                let ent = entity.get_entity();
                let pos = ent.pos.load();
                (ent.is_alive() && pos.squared_distance_to_vec(&center) <= max_dist_sq)
                    .then_some((pos, ent.height()))
            })
            .collect();

        let mut rng = rand::rng();
        let eligible = if rng.random_bool(0.5) {
            &nearby_mobs
        } else {
            &nearby_players
        };
        if eligible.is_empty() {
            return None;
        }
        let (entity_pos, entity_height) = if eligible.len() == 1 {
            eligible[0]
        } else {
            eligible[rng.random_range(0..eligible.len())]
        };

        let try_spawn_pos = Vector3::new(
            entity_pos.x,
            entity_pos.y + f64::from(entity_height) + 2.0 + f64::from(rng.random_range(0..4)),
            entity_pos.z,
        );
        let hit = world.clip(&pumpkin_world::clip::ClipContext::new(
            entity_pos,
            try_spawn_pos,
            pumpkin_world::clip::ClipBlock::Visual,
            pumpkin_world::clip::ClipFluid::None,
        ));
        let down = hit
            .block_pos
            .to_centered_f64()
            .sub(&Vector3::new(0.0, 1.0, 0.0));
        let block_pos_down = BlockPos::floored_v(down);
        world
            .get_block_state(&block_pos_down)
            .collision_shapes
            .is_empty()
            .then_some(down)
    }

    /// Vanilla `TrialSpawner.ejectReward`.
    pub fn eject_reward(world: &Arc<World>, pos: BlockPos, ejecting_loot_table: &str) {
        let Some(loot_table) = world.get_loot_table(ejecting_loot_table) else {
            return;
        };
        let loot_drops = loot_table.generate_loot_with_context(
            None,
            &crate::world::loot::LootContextParameters {
                world: Some(world),
                ..Default::default()
            },
        );
        if loot_drops.is_empty() {
            return;
        }
        for item in loot_drops {
            spawn_item(
                world,
                item,
                2,
                BlockDirection::Up,
                pos.to_f64().add(&Vector3::new(0.5, 1.2, 0.5)),
            );
        }
        world.sync_world_event(WorldEvent::AnimationTrialSpawnerEjectItem, pos, 0);
    }

    fn tick_server(
        &mut self,
        world: &Arc<World>,
        spawner_pos: BlockPos,
        is_ominous: bool,
    ) -> Option<TrialSpawnerSpawn> {
        self.is_ominous = is_ominous;
        let current_state = self.get_state(world, spawner_pos);
        let game_time = world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .query_gametime();

        let tracked_before = self.data.current_mobs.len();
        self.data
            .current_mobs
            .retain(|&id| !Self::should_mob_be_untracked(world, spawner_pos, id));
        if self.data.current_mobs.len() != tracked_before {
            self.data.next_mob_spawns_at =
                game_time + i64::from(self.active_config().ticks_between_spawn);
        }

        let mut spawned = None;
        let next_state =
            self.tick_and_get_next(world, spawner_pos, current_state, game_time, &mut spawned);
        if next_state != current_state {
            self.set_state(world, spawner_pos, next_state);
        }
        spawned
    }

    fn should_mob_be_untracked(world: &World, spawner_pos: BlockPos, id: Uuid) -> bool {
        world.get_entity_by_uuid(id).is_none_or(|entity| {
            let entity = entity.get_entity();
            !entity.is_alive()
                || entity
                    .block_pos
                    .load()
                    .0
                    .to_f64()
                    .squared_distance_to_vec(&spawner_pos.0.to_f64())
                    > Self::MAX_MOB_TRACKING_DISTANCE_SQR
        })
    }

    /// Vanilla `TrialSpawnerState.tickAndGetNext`.
    #[allow(clippy::too_many_lines)]
    fn tick_and_get_next(
        &mut self,
        world: &Arc<World>,
        spawner_pos: BlockPos,
        current_state: TrialSpawnerState,
        game_time: i64,
        spawned: &mut Option<TrialSpawnerSpawn>,
    ) -> TrialSpawnerState {
        // Vanilla reads `activeConfig()` once up front, so a spawner that turns ominous mid-tick
        // still finishes the tick with its normal config.
        let is_ominous = self.is_ominous;

        match current_state {
            TrialSpawnerState::Inactive => {
                if self
                    .data
                    .get_or_create_display_entity(self.config.active(is_ominous))
                    .is_some()
                {
                    TrialSpawnerState::WaitingForPlayers
                } else {
                    TrialSpawnerState::Inactive
                }
            }
            TrialSpawnerState::WaitingForPlayers => {
                if !self.can_spawn_in_level(world) {
                    self.data.reset_statistics();
                    TrialSpawnerState::WaitingForPlayers
                } else if !self.data.has_mob_to_spawn(self.config.active(is_ominous)) {
                    TrialSpawnerState::Inactive
                } else {
                    self.try_detect_players(world, spawner_pos, current_state, game_time);
                    if self.data.detected_players.is_empty() {
                        TrialSpawnerState::WaitingForPlayers
                    } else {
                        TrialSpawnerState::Active
                    }
                }
            }
            TrialSpawnerState::Active => {
                if !self.can_spawn_in_level(world) {
                    self.data.reset_statistics();
                    return TrialSpawnerState::WaitingForPlayers;
                }
                if !self.data.has_mob_to_spawn(self.config.active(is_ominous)) {
                    return TrialSpawnerState::Inactive;
                }
                let additional_players = self.data.count_additional_players();
                self.try_detect_players(world, spawner_pos, current_state, game_time);
                if self.is_ominous {
                    self.spawn_ominous_item_spawner(world, spawner_pos, game_time);
                }

                let config = self.config.active(is_ominous);
                if self
                    .data
                    .has_finished_spawning_all_mobs(config, additional_players)
                {
                    if self.data.have_all_current_mobs_died() {
                        self.data.cooldown_ends_at = game_time + self.config.target_cooldown_length;
                        self.data.total_mobs_spawned = 0;
                        self.data.next_mob_spawns_at = 0;
                        return TrialSpawnerState::WaitingForRewardEjection;
                    }
                } else if self.data.is_ready_to_spawn_next_mob(
                    game_time,
                    config,
                    additional_players,
                ) && let Some(new_spawn) = self.spawn_mob(world, spawner_pos)
                {
                    let config = self.config.active(is_ominous);
                    self.data
                        .current_mobs
                        .insert(new_spawn.entity.get_entity().entity_uuid);
                    *spawned = Some(new_spawn);
                    self.data.total_mobs_spawned += 1;
                    self.data.next_mob_spawns_at =
                        game_time + i64::from(config.ticks_between_spawn);
                    if let Some(entry) = WeightedSpawnData::get_random(&config.spawn_potentials) {
                        self.data.next_spawn_data = Some(entry.clone());
                        self.data.pending_update = true;
                    }
                }
                TrialSpawnerState::Active
            }
            TrialSpawnerState::WaitingForRewardEjection => {
                if self.data.is_ready_to_open_shutter(
                    game_time,
                    Self::DELAY_BEFORE_EJECT_AFTER_KILLING_LAST_MOB,
                    self.config.target_cooldown_length,
                ) {
                    world.play_block_sound(
                        Sound::BlockTrialSpawnerOpenShutter,
                        SoundCategory::Blocks,
                        spawner_pos,
                    );
                    TrialSpawnerState::EjectingReward
                } else {
                    TrialSpawnerState::WaitingForRewardEjection
                }
            }
            TrialSpawnerState::EjectingReward => {
                if !self.data.is_ready_to_eject_items(
                    game_time,
                    Self::TIME_BETWEEN_EACH_EJECTION,
                    self.config.target_cooldown_length,
                ) {
                    return TrialSpawnerState::EjectingReward;
                }
                let Some(&player_id) = self.data.detected_players.iter().next() else {
                    world.play_block_sound(
                        Sound::BlockTrialSpawnerCloseShutter,
                        SoundCategory::Blocks,
                        spawner_pos,
                    );
                    self.data.ejecting_loot_table = None;
                    return TrialSpawnerState::Cooldown;
                };
                if self.data.ejecting_loot_table.is_none() {
                    self.data.ejecting_loot_table =
                        self.config.active(is_ominous).pick_loot_table();
                }
                if let Some(loot_table) = &self.data.ejecting_loot_table {
                    Self::eject_reward(world, spawner_pos, loot_table);
                }
                self.data.detected_players.remove(&player_id);
                TrialSpawnerState::EjectingReward
            }
            TrialSpawnerState::Cooldown => {
                self.try_detect_players(world, spawner_pos, current_state, game_time);
                if !self.data.detected_players.is_empty() {
                    self.data.total_mobs_spawned = 0;
                    self.data.next_mob_spawns_at = 0;
                    TrialSpawnerState::Active
                } else if self.data.is_cooldown_finished(game_time) {
                    self.remove_ominous(world, spawner_pos);
                    self.data.reset();
                    TrialSpawnerState::WaitingForPlayers
                } else {
                    TrialSpawnerState::Cooldown
                }
            }
        }
    }

    pub fn override_entity_to_spawn(
        &mut self,
        entity_type: &'static EntityType,
        world: &Arc<World>,
        spawner_pos: BlockPos,
    ) {
        self.data.reset();
        self.config = self.config.override_entity(entity_type);
        self.set_state(world, spawner_pos, TrialSpawnerState::Inactive);
    }

    pub const fn set_player_detector(&mut self, player_detector: PlayerDetector) {
        self.player_detector = player_detector;
    }

    pub const fn override_peaceful_and_mob_spawn_rule(&mut self) {
        self.override_peaceful_and_mob_spawn_rule = true;
    }
}

pub struct TrialSpawnerBlockEntity {
    pub position: BlockPos,
    pub trial_spawner: Mutex<TrialSpawner>,
}

impl BlockEntity for TrialSpawnerBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        let block_id = world.get_block_state_id(&self.position);
        let block = world.get_block(&self.position);
        let is_ominous = if block.id == pumpkin_data::BlockId::TRIAL_SPAWNER {
            TrialSpawnerLikeProperties::from_state_id(block_id).ominous
        } else {
            false
        };

        let (spawned, pending_update) =
            self.trial_spawner
                .lock()
                .map_or((None, false), |mut spawner| {
                    (
                        spawner.tick_server(world, self.position, is_ominous),
                        std::mem::take(&mut spawner.data.pending_update),
                    )
                });
        // Listeners may read the spawner, so its lock must be free by now.
        if let Some(spawned) = spawned {
            world.emit_game_event_with_context(
                GameEvent::EntityPlace.name(),
                spawned.position.to_centered_f64(),
                &GameEventContext {
                    source_entity: Some(spawned.entity.as_ref()),
                },
            );
        }
        if pending_update && let Some(entity) = world.get_block_entity(&self.position) {
            world.update_block_entity(&entity);
        }
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let mut spawner = TrialSpawner::default();
        spawner.load(nbt);
        Self {
            position,
            trial_spawner: Mutex::new(spawner),
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        if let Ok(spawner) = self.trial_spawner.lock() {
            spawner.store(nbt);
        }
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        self.trial_spawner.try_lock().ok().map(|spawner| {
            let mut nbt = NbtCompound::new();
            spawner.store(&mut nbt);
            nbt
        })
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl TrialSpawnerBlockEntity {
    pub const ID: &'static str = "minecraft:trial_spawner";

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            trial_spawner: Mutex::new(TrialSpawner::default()),
        }
    }

    #[must_use]
    pub fn with_config(position: BlockPos, config: TrialSpawnerFullConfig) -> Self {
        Self {
            position,
            trial_spawner: Mutex::new(TrialSpawner::new(config, PlayerDetector::default())),
        }
    }

    #[must_use]
    pub fn from_key(position: BlockPos, key: &TrialSpawnerKey) -> Self {
        Self::with_config(position, TrialSpawnerFullConfig::from_key(key))
    }

    pub fn set_entity_type(&self, entity_type: &'static EntityType, world: &Arc<World>) {
        if let Ok(mut spawner) = self.trial_spawner.lock() {
            spawner.override_entity_to_spawn(entity_type, world, self.position);
        }
    }

    pub fn set_trial_spawner_key(&self, key: &TrialSpawnerKey, world: &Arc<World>) {
        if let Ok(mut spawner) = self.trial_spawner.lock() {
            spawner.config = TrialSpawnerFullConfig::from_key(key);
            spawner.data.reset();
            spawner.set_state(world, self.position, TrialSpawnerState::Inactive);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::entity::{
        Entity,
        ai::test_support,
        mob::{Mob, MobEntity},
    };
    use crate::world::game_event::GameEventListener;
    use pumpkin_data::{Block, dimension::Dimension};
    use pumpkin_world::chunk::ChunkData;
    use pumpkin_world::world::BlockFlags;

    struct SpawnEvents {
        listener: MobEntity,
        spawner: Arc<TrialSpawnerBlockEntity>,
        placements: Mutex<Vec<(Vector3<f64>, Option<Uuid>)>>,
    }

    impl Mob for SpawnEvents {
        fn get_mob_entity(&self) -> &MobEntity {
            &self.listener
        }

        fn for_each_game_event_listener(&self, visit: &mut dyn FnMut(&dyn GameEventListener)) {
            visit(self);
        }
    }

    impl GameEventListener for SpawnEvents {
        fn listener_position(&self) -> Vector3<f64> {
            self.get_entity().pos.load()
        }

        fn listener_radius(&self) -> i32 {
            GameEvent::EntityPlace.notification_radius()
        }

        fn handle_game_event(
            &self,
            _world: &World,
            event: GameEvent,
            context: &GameEventContext<'_>,
            position: Vector3<f64>,
        ) -> bool {
            if event != GameEvent::EntityPlace {
                return false;
            }
            let source = context
                .source_entity
                .map(|entity| entity.get_entity().entity_uuid);
            // World::post_game_event calls listeners inline during the block entity tick.
            let recorded_spawn = self
                .spawner
                .trial_spawner
                .try_lock()
                .ok()
                .and_then(|spawner| spawner.data.current_mobs.iter().next().copied());
            assert_eq!(source, recorded_spawn);
            self.placements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((position, source));
            true
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn flooded_trial_spawner_counts_only_the_spawn_after_draining()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        let below = BlockPos::new(8, 63, 8);
        let above = BlockPos::new(8, 65, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(&below, Block::STONE.default_state.id, BlockFlags::empty());
        world.set_block_state(
            &pos,
            Block::TRIAL_SPAWNER.default_state.id,
            BlockFlags::empty(),
        );
        world.set_block_state(&above, Block::WATER.default_state.id, BlockFlags::empty());

        let mut config = TrialSpawnerFullConfig::from_key(&TrialSpawnerKey::Breeze);
        config.normal.spawn_range = 0;
        let mut trial = TrialSpawner::new(config, PlayerDetector::default());
        trial.data.detected_players.insert(Uuid::new_v4());
        trial.set_state(&world, pos, TrialSpawnerState::Active);
        let spawner = Arc::new(TrialSpawnerBlockEntity {
            position: pos,
            trial_spawner: Mutex::new(trial),
        });
        world.add_block_entity(spawner.clone());
        let events = Arc::new(SpawnEvents {
            listener: MobEntity::new(Entity::new(
                world.clone(),
                Vector3::new(12.5, 65.0, 8.5),
                &EntityType::ZOMBIE,
            )),
            spawner: spawner.clone(),
            placements: Mutex::new(Vec::new()),
        });
        assert!(world.add_entity_silent(events.clone()));

        let spawn_count = || {
            spawner
                .trial_spawner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .data
                .total_mobs_spawned
        };
        for _ in 0..64 {
            spawner.tick(&world);
        }
        assert_eq!(spawn_count(), 0);
        assert!(
            events
                .placements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
        );

        world.set_block_state(&above, Block::AIR.default_state.id, BlockFlags::empty());
        for _ in 0..64 {
            spawner.tick(&world);
            if spawn_count() > 0 {
                break;
            }
        }
        assert_eq!(spawn_count(), 1);
        let placements = std::mem::take(
            &mut *events
                .placements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let [(position, Some(uuid))] = placements.as_slice() else {
            return Err(
                "Expected one entity placement event after releasing the spawner lock".into(),
            );
        };
        let breeze = world
            .get_entity_by_uuid(*uuid)
            .ok_or("Missing spawned Breeze")?;
        assert_eq!(breeze.get_entity().entity_type, &EntityType::BREEZE);
        assert_eq!(*position, above.to_centered_f64());

        server.shutdown().await;
        Ok(())
    }

    #[test]
    fn trial_spawner_config_scaling() {
        let config = TrialSpawnerConfig {
            total_mobs: 6.0,
            simultaneous_mobs: 2.0,
            total_mobs_added_per_player: 2.0,
            simultaneous_mobs_added_per_player: 1.0,
            ..Default::default()
        };

        assert_eq!(config.calculate_target_total_mobs(0), 6);
        assert_eq!(config.calculate_target_simultaneous_mobs(0), 2);

        assert_eq!(config.calculate_target_total_mobs(1), 8);
        assert_eq!(config.calculate_target_simultaneous_mobs(1), 3);

        assert_eq!(config.calculate_target_total_mobs(2), 10);
        assert_eq!(config.calculate_target_simultaneous_mobs(2), 4);
    }

    #[test]
    fn trial_spawner_nbt_roundtrip() {
        let mut original = TrialSpawner::default();
        let test_uuid = Uuid::new_v4();
        original.data.detected_players.insert(test_uuid);
        original.data.total_mobs_spawned = 3;
        original.data.cooldown_ends_at = 12345;
        original.config.target_cooldown_length = 36000;
        original.config.required_player_range = 14;

        let mut nbt = NbtCompound::new();
        original.store(&mut nbt);

        let mut loaded = TrialSpawner::default();
        loaded.load(&nbt);

        assert_eq!(loaded.data.total_mobs_spawned, 3);
        assert_eq!(loaded.data.cooldown_ends_at, 12345);
        assert_eq!(loaded.config.target_cooldown_length, 36000);
        assert_eq!(loaded.config.required_player_range, 14);
        assert!(loaded.data.detected_players.contains(&test_uuid));
    }
}
