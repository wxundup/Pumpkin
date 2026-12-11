use super::BlockEntity;
use super::trial_spawner::PlayerDetector;
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::world::World;
use crate::world::loot::{LootContextParameters, generate_loot_from_handle};
use pumpkin_data::block_properties::{VaultLikeProperties, VaultState};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_data::world::WorldEvent;
use pumpkin_data::{Block, BlockDirection};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::identifier::Identifier;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;
use rand::seq::IndexedRandom;
use std::sync::{Arc, Mutex, PoisonError};
use uuid::Uuid;

const TRIAL_CHAMBERS_REWARD: &str = "minecraft:chests/trial_chambers/reward";
const DEFAULT_ACTIVATION_RANGE: f64 = 4.0;
const DEFAULT_DEACTIVATION_RANGE: f64 = 4.5;
const MAX_REWARD_PLAYERS: usize = 128;
const UNLOCKING_DELAY_TICKS: i64 = 14;
const DISPLAY_CYCLE_TICK_RATE: i64 = 20;
const INSERT_FAIL_SOUND_BUFFER_TICKS: i64 = 15;
const UPDATE_CONNECTED_PLAYERS_TICK_RATE: i64 = 20;
const DELAY_BETWEEN_EJECTIONS_TICKS: i64 = 20;
const DELAY_BEFORE_FIRST_EJECTION_TICKS: i64 = 20;

fn loot_table_key(value: &str) -> Option<String> {
    Identifier::try_from(value).ok().map(|id| id.to_string())
}

/// Vanilla `lenientOptionalFieldOf` over a list: one bad element drops the whole list.
fn read_list<T>(nbt: &NbtCompound, name: &str, read: impl Fn(&NbtTag) -> Option<T>) -> Vec<T> {
    nbt.get_list(name)
        .and_then(|list| list.iter().map(read).collect())
        .unwrap_or_default()
}

fn read_item(tag: &NbtTag) -> Option<ItemStack> {
    tag.extract_compound().and_then(ItemStack::read_item_stack)
}

fn uuid_list(uuids: &[Uuid]) -> Vec<NbtTag> {
    uuids.iter().map(|uuid| NbtTag::uuid(*uuid)).collect()
}

/// Iteration order of a Java `HashSet<UUID>` filled through `Collectors.toSet()`.
fn java_hash_set_order(mut uuids: Vec<Uuid>) -> Vec<Uuid> {
    let mut capacity = 16;
    while uuids.len() * 4 > capacity * 3 {
        capacity *= 2;
    }
    uuids.sort_by_key(|uuid| {
        let (most, least) = uuid.as_u64_pair();
        let hilo = most ^ least;
        let hash = ((hilo >> 32) as i32) ^ (hilo as i32);
        (hash ^ ((hash as u32) >> 16) as i32) as usize & (capacity - 1)
    });
    uuids
}

/// Vanilla `VaultConfig`.
pub struct VaultConfig {
    pub loot_table: String,
    pub activation_range: f64,
    pub deactivation_range: f64,
    pub key_item: ItemStack,
    pub override_loot_table_to_display: Option<String>,
}

impl Default for VaultConfig {
    fn default() -> Self {
        Self {
            loot_table: TRIAL_CHAMBERS_REWARD.to_string(),
            activation_range: DEFAULT_ACTIVATION_RANGE,
            deactivation_range: DEFAULT_DEACTIVATION_RANGE,
            key_item: ItemStack::new(1, &Item::TRIAL_KEY),
            override_loot_table_to_display: None,
        }
    }
}

impl VaultConfig {
    fn read(nbt: &NbtCompound) -> Option<Self> {
        let config = Self {
            loot_table: nbt
                .get_string("loot_table")
                .and_then(loot_table_key)
                .unwrap_or_else(|| TRIAL_CHAMBERS_REWARD.to_string()),
            activation_range: nbt
                .get_numeric_double("activation_range")
                .unwrap_or(DEFAULT_ACTIVATION_RANGE),
            deactivation_range: nbt
                .get_numeric_double("deactivation_range")
                .unwrap_or(DEFAULT_DEACTIVATION_RANGE),
            key_item: nbt
                .get_compound("key_item")
                .and_then(ItemStack::read_item_stack)
                .unwrap_or_else(|| ItemStack::EMPTY.clone()),
            override_loot_table_to_display: nbt
                .get_string("override_loot_table_to_display")
                .and_then(loot_table_key),
        };
        (config.activation_range <= config.deactivation_range).then_some(config)
    }

    fn write(&self) -> NbtCompound {
        let mut nbt = NbtCompound::new();
        if self.loot_table != TRIAL_CHAMBERS_REWARD {
            nbt.put_string("loot_table", self.loot_table.clone());
        }
        if self.activation_range.to_bits() != DEFAULT_ACTIVATION_RANGE.to_bits() {
            nbt.put_double("activation_range", self.activation_range);
        }
        if self.deactivation_range.to_bits() != DEFAULT_DEACTIVATION_RANGE.to_bits() {
            nbt.put_double("deactivation_range", self.deactivation_range);
        }
        if let Some(key_item) = self.key_item.to_nbt() {
            nbt.put_compound("key_item", key_item);
        }
        if let Some(table) = &self.override_loot_table_to_display {
            nbt.put_string("override_loot_table_to_display", table.clone());
        }
        nbt
    }
}

/// Vanilla `VaultServerData`.
#[derive(Default)]
pub struct VaultServerData {
    rewarded_players: Vec<Uuid>,
    state_updating_resumes_at: i64,
    items_to_eject: Vec<ItemStack>,
    last_insert_fail_timestamp: i64,
    total_ejections_needed: i32,
    is_dirty: bool,
}

impl VaultServerData {
    /// Vanilla loads through `VaultServerData.set`, which leaves `totalEjectionsNeeded` at zero.
    fn read(nbt: &NbtCompound) -> Self {
        Self {
            rewarded_players: read_list(nbt, "rewarded_players", NbtTag::extract_uuid),
            state_updating_resumes_at: nbt
                .get("state_updating_resumes_at")
                .and_then(NbtTag::as_numeric_long)
                .unwrap_or(0),
            items_to_eject: read_list(nbt, "items_to_eject", read_item),
            ..Self::default()
        }
    }

    fn write(&self) -> NbtCompound {
        let mut nbt = NbtCompound::new();
        if !self.rewarded_players.is_empty() {
            nbt.put_list("rewarded_players", uuid_list(&self.rewarded_players));
        }
        if self.state_updating_resumes_at != 0 {
            nbt.put_long("state_updating_resumes_at", self.state_updating_resumes_at);
        }
        if !self.items_to_eject.is_empty() {
            nbt.put_list(
                "items_to_eject",
                self.items_to_eject
                    .iter()
                    .filter_map(ItemStack::to_nbt)
                    .map(NbtTag::Compound)
                    .collect(),
            );
        }
        if self.total_ejections_needed != 0 {
            nbt.put_int("total_ejections_needed", self.total_ejections_needed);
        }
        nbt
    }

    fn add_to_rewarded_players(&mut self, player: Uuid) {
        if !self.rewarded_players.contains(&player) {
            self.rewarded_players.push(player);
            if self.rewarded_players.len() > MAX_REWARD_PLAYERS {
                self.rewarded_players.remove(0);
            }
        }
        self.is_dirty = true;
    }

    const fn pause_state_updating_until(&mut self, game_time: i64) {
        self.state_updating_resumes_at = game_time;
        self.is_dirty = true;
    }

    const fn mark_ejection_finished(&mut self) {
        self.total_ejections_needed = 0;
        self.is_dirty = true;
    }

    fn set_items_to_eject(&mut self, items: Vec<ItemStack>) {
        self.total_ejections_needed = items.len() as i32;
        self.items_to_eject = items;
        self.is_dirty = true;
    }

    fn get_next_item_to_eject(&self) -> ItemStack {
        self.items_to_eject
            .last()
            .cloned()
            .unwrap_or_else(|| ItemStack::EMPTY.clone())
    }

    fn pop_next_item_to_eject(&mut self) -> ItemStack {
        self.items_to_eject.pop().map_or_else(
            || ItemStack::EMPTY.clone(),
            |item| {
                self.is_dirty = true;
                item
            },
        )
    }

    fn ejection_progress(&self) -> f32 {
        if self.total_ejections_needed == 1 {
            return 1.0;
        }
        let total = self.total_ejections_needed as f32;
        1.0 - (self.items_to_eject.len() as f32 - 1.0) / (total - 1.0)
    }
}

/// Vanilla `VaultSharedData`.
pub struct VaultSharedData {
    display_item: ItemStack,
    connected_players: Vec<Uuid>,
    connected_particles_range: f64,
    is_dirty: bool,
}

impl Default for VaultSharedData {
    fn default() -> Self {
        Self {
            display_item: ItemStack::EMPTY.clone(),
            connected_players: Vec::new(),
            connected_particles_range: DEFAULT_DEACTIVATION_RANGE,
            is_dirty: false,
        }
    }
}

impl VaultSharedData {
    fn read(nbt: &NbtCompound) -> Self {
        Self {
            display_item: nbt
                .get_compound("display_item")
                .and_then(ItemStack::read_item_stack)
                .unwrap_or_else(|| ItemStack::EMPTY.clone()),
            connected_players: read_list(nbt, "connected_players", NbtTag::extract_uuid),
            connected_particles_range: nbt
                .get_numeric_double("connected_particles_range")
                .unwrap_or(DEFAULT_DEACTIVATION_RANGE),
            is_dirty: false,
        }
    }

    fn write(&self) -> NbtCompound {
        let mut nbt = NbtCompound::new();
        if let Some(item) = self.display_item.to_nbt() {
            nbt.put_compound("display_item", item);
        }
        if !self.connected_players.is_empty() {
            nbt.put_list("connected_players", uuid_list(&self.connected_players));
        }
        if self.connected_particles_range.to_bits() != DEFAULT_DEACTIVATION_RANGE.to_bits() {
            nbt.put_double("connected_particles_range", self.connected_particles_range);
        }
        nbt
    }

    fn set_display_item(&mut self, stack: ItemStack) {
        if !self.display_item.are_equal(&stack) {
            self.display_item = stack;
            self.is_dirty = true;
        }
    }

    fn update_connected_players_within_range(
        &mut self,
        world: &World,
        pos: BlockPos,
        server_data: &VaultServerData,
        limit: f64,
    ) {
        let mut current: Vec<Uuid> = PlayerDetector::IncludingCreativePlayers
            .detect(world, pos, limit, false)
            .into_iter()
            .filter(|uuid| !server_data.rewarded_players.contains(uuid))
            .collect();
        current.dedup();
        let unchanged = current.len() == self.connected_players.len()
            && current
                .iter()
                .all(|uuid| self.connected_players.contains(uuid));
        if !unchanged {
            self.connected_players = java_hash_set_order(current);
            self.is_dirty = true;
        }
    }
}

struct VaultData {
    config: VaultConfig,
    server_data: VaultServerData,
    shared_data: VaultSharedData,
}

pub struct VaultBlockEntity {
    pub position: BlockPos,
    data: Mutex<VaultData>,
}

fn game_time(world: &World) -> i64 {
    world
        .level_time
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .query_gametime()
}

fn play_sound(world: &World, pos: BlockPos, sound: Sound) {
    world.play_sound_fine(
        sound,
        SoundCategory::Blocks,
        &pos.to_centered_f64(),
        1.0,
        1.0,
    );
}

/// Vanilla `VaultBlockEntity.Server.canEjectReward`.
fn can_eject_reward(config: &VaultConfig, state: VaultState) -> bool {
    !config.key_item.is_empty() && state != VaultState::Inactive
}

/// Vanilla `VaultBlockEntity.Server.cycleDisplayItemFromLootTable`.
fn cycle_display_item(
    world: &World,
    pos: BlockPos,
    state: VaultState,
    config: &VaultConfig,
    shared_data: &mut VaultSharedData,
) {
    if !can_eject_reward(config, state) {
        shared_data.set_display_item(ItemStack::EMPTY.clone());
        return;
    }
    let table = config
        .override_loot_table_to_display
        .as_deref()
        .unwrap_or(&config.loot_table);
    let items = world
        .get_loot_table(table)
        .map(|handle| {
            let params = LootContextParameters {
                world: Some(world),
                position: Some(pos.to_centered_f64()),
                ..Default::default()
            };
            // Vanilla rolls the display item from `serverLevel.getRandom()`, not the table's sequence.
            generate_loot_from_handle(&handle, Some(rand::random()), &params)
        })
        .unwrap_or_default();
    shared_data.set_display_item(
        items
            .choose(&mut rand::rng())
            .cloned()
            .unwrap_or_else(|| ItemStack::EMPTY.clone()),
    );
}

/// Vanilla `VaultState.ejectResultItem`.
fn eject_result_item(world: &Arc<World>, pos: BlockPos, item: ItemStack, sound_progress: f32) {
    let position = pos.to_f64().add(&Vector3::new(0.5, 1.2, 0.5));
    crate::block::blocks::redstone::dispenser::spawn_item(
        world,
        item,
        2,
        BlockDirection::Up,
        position,
    );
    world.sync_world_event(WorldEvent::AnimationVaultEjectItem, pos, 0);
    world.play_sound_fine(
        Sound::BlockVaultEjectItem,
        SoundCategory::Blocks,
        &pos.to_centered_f64(),
        1.0,
        0.4f32.mul_add(sound_progress, 0.8),
    );
}

impl VaultData {
    /// Vanilla `VaultState.updateStateForConnectedPlayers`.
    fn update_state_for_connected_players(
        &mut self,
        world: &World,
        pos: BlockPos,
        game_time: i64,
        range: f64,
    ) -> VaultState {
        self.shared_data.update_connected_players_within_range(
            world,
            pos,
            &self.server_data,
            range,
        );
        self.server_data
            .pause_state_updating_until(game_time + UPDATE_CONNECTED_PLAYERS_TICK_RATE);
        if self.shared_data.connected_players.is_empty() {
            VaultState::Inactive
        } else {
            VaultState::Active
        }
    }

    /// Vanilla `VaultState.tickAndGetNext`.
    fn tick_and_get_next(
        &mut self,
        world: &Arc<World>,
        pos: BlockPos,
        state: VaultState,
        game_time: i64,
    ) -> VaultState {
        match state {
            VaultState::Inactive => self.update_state_for_connected_players(
                world,
                pos,
                game_time,
                self.config.activation_range,
            ),
            VaultState::Active => self.update_state_for_connected_players(
                world,
                pos,
                game_time,
                self.config.deactivation_range,
            ),
            VaultState::Unlocking => {
                self.server_data
                    .pause_state_updating_until(game_time + DELAY_BEFORE_FIRST_EJECTION_TICKS);
                VaultState::Ejecting
            }
            VaultState::Ejecting => {
                if self.server_data.items_to_eject.is_empty() {
                    self.server_data.mark_ejection_finished();
                    return self.update_state_for_connected_players(
                        world,
                        pos,
                        game_time,
                        self.config.deactivation_range,
                    );
                }
                let progress = self.server_data.ejection_progress();
                let item = self.server_data.pop_next_item_to_eject();
                eject_result_item(world, pos, item, progress);
                self.shared_data
                    .set_display_item(self.server_data.get_next_item_to_eject());
                self.server_data
                    .pause_state_updating_until(game_time + DELAY_BETWEEN_EJECTIONS_TICKS);
                VaultState::Ejecting
            }
        }
    }

    /// Vanilla `VaultBlockEntity.Server.setVaultState`, then `VaultState.onTransition`.
    fn set_vault_state(
        &mut self,
        world: &Arc<World>,
        pos: BlockPos,
        block: &Block,
        mut props: VaultLikeProperties,
        next: VaultState,
    ) {
        let current = props.vault_state;
        props.vault_state = next;
        world.set_block_state(&pos, props.to_state_id(block), BlockFlags::NOTIFY_ALL);
        if current == VaultState::Ejecting {
            play_sound(world, pos, Sound::BlockVaultCloseShutter);
        }
        let ominous = i32::from(props.ominous);
        match next {
            VaultState::Inactive => {
                self.shared_data.set_display_item(ItemStack::EMPTY.clone());
                world.sync_world_event(WorldEvent::AnimationVaultDeactivate, pos, ominous);
            }
            VaultState::Active => {
                if self.shared_data.display_item.is_empty() {
                    cycle_display_item(world, pos, next, &self.config, &mut self.shared_data);
                }
                world.sync_world_event(WorldEvent::AnimationVaultActivate, pos, ominous);
            }
            VaultState::Unlocking => play_sound(world, pos, Sound::BlockVaultInsertItem),
            VaultState::Ejecting => play_sound(world, pos, Sound::BlockVaultOpenShutter),
        }
    }
}

impl BlockEntity for VaultBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        let (block, state_id) = world.get_block_and_state_id(&self.position);
        if block != &Block::VAULT {
            return;
        }
        let props = VaultLikeProperties::from_state_id(state_id);
        let game_time = game_time(world);
        let shared_dirty = {
            let mut data = self.data.lock().unwrap_or_else(PoisonError::into_inner);
            let state = props.vault_state;
            if game_time % DISPLAY_CYCLE_TICK_RATE == 0 && state == VaultState::Active {
                let VaultData {
                    config,
                    shared_data,
                    ..
                } = &mut *data;
                cycle_display_item(world, self.position, state, config, shared_data);
            }
            if game_time >= data.server_data.state_updating_resumes_at {
                let next = data.tick_and_get_next(world, self.position, state, game_time);
                if next != state {
                    data.set_vault_state(world, self.position, block, props, next);
                }
            }
            let shared_dirty = data.shared_data.is_dirty;
            data.server_data.is_dirty = false;
            data.shared_data.is_dirty = false;
            shared_dirty
        };
        if shared_dirty && let Some(entity) = world.get_block_entity(&self.position) {
            world.update_block_entity(&entity);
        }
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        Self {
            position,
            data: Mutex::new(VaultData {
                config: nbt
                    .get_compound("config")
                    .and_then(VaultConfig::read)
                    .unwrap_or_default(),
                server_data: nbt
                    .get_compound("server_data")
                    .map(VaultServerData::read)
                    .unwrap_or_default(),
                shared_data: nbt
                    .get_compound("shared_data")
                    .map(VaultSharedData::read)
                    .unwrap_or_default(),
            }),
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let data = self.data.lock().unwrap_or_else(PoisonError::into_inner);
        nbt.put_compound("config", data.config.write());
        nbt.put_compound("shared_data", data.shared_data.write());
        nbt.put_compound("server_data", data.server_data.write());
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let data = self.data.try_lock().ok()?;
        let mut nbt = NbtCompound::new();
        nbt.put_compound("shared_data", data.shared_data.write());
        Some(nbt)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl VaultBlockEntity {
    pub const ID: &'static str = "minecraft:vault";

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            data: Mutex::new(VaultData {
                config: VaultConfig::default(),
                server_data: VaultServerData::default(),
                shared_data: VaultSharedData::default(),
            }),
        }
    }

    /// Vanilla `VaultBlockEntity.Server.tryInsertKey`.
    pub fn try_insert_key(
        &self,
        world: &Arc<World>,
        block: &Block,
        props: VaultLikeProperties,
        player: &Arc<Player>,
        stack: &mut ItemStack,
    ) {
        let pos = self.position;
        let mut data = self.data.lock().unwrap_or_else(PoisonError::into_inner);
        if !can_eject_reward(&data.config, props.vault_state) {
            return;
        }
        let key = &data.config.key_item;
        let fail_sound =
            if !stack.are_items_and_components_equal(key) || stack.item_count < key.item_count {
                Some(Sound::BlockVaultInsertItemFail)
            } else if data
                .server_data
                .rewarded_players
                .contains(&player.gameprofile.id)
            {
                Some(Sound::BlockVaultRejectRewardedPlayer)
            } else {
                None
            };
        let game_time = game_time(world);
        if let Some(sound) = fail_sound {
            if game_time
                >= data.server_data.last_insert_fail_timestamp + INSERT_FAIL_SOUND_BUFFER_TICKS
            {
                play_sound(world, pos, sound);
                data.server_data.last_insert_fail_timestamp = game_time;
            }
            return;
        }

        let items = world
            .get_loot_table(&data.config.loot_table)
            .map(|handle| {
                let params = LootContextParameters {
                    world: Some(world),
                    position: Some(pos.to_centered_f64()),
                    luck: player
                        .living_entity
                        .get_attribute_value(&pumpkin_data::attributes::Attributes::LUCK)
                        as f32,
                    this_entity: Some(player.as_ref() as &dyn EntityBase),
                    tool: Some(stack.clone()),
                    ..Default::default()
                };
                generate_loot_from_handle(&handle, None, &params)
            })
            .unwrap_or_default();
        if items.is_empty() {
            return;
        }

        player.increment_stat(StatisticCategory::Used, i32::from(stack.item.id), 1);
        stack.decrement_unless_creative(player.gamemode.load(), data.config.key_item.item_count);

        data.server_data.set_items_to_eject(items);
        let next = data.server_data.get_next_item_to_eject();
        data.shared_data.set_display_item(next);
        data.server_data
            .pause_state_updating_until(game_time + UNLOCKING_DELAY_TICKS);
        data.set_vault_state(world, pos, block, props, VaultState::Unlocking);

        data.server_data
            .add_to_rewarded_players(player.gameprofile.id);
        let range = data.config.deactivation_range;
        let VaultData {
            server_data,
            shared_data,
            ..
        } = &mut *data;
        shared_data.update_connected_players_within_range(world, pos, server_data, range);
    }
}
