use crate::entity::player::Player;
use crate::server::Server;
use dashmap::DashMap;
use indexmap::IndexMap;
use pumpkin_data::data_component_impl::{EquipmentType, MapIdImpl};
use pumpkin_data::dimension::Dimension;
use pumpkin_data::fluid::Fluid;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::map_color::MapColor;
use pumpkin_data::map_decoration::MapDecorationType;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockDirection, BlockState, BlockStateId};
use pumpkin_inventory::Inventory;
use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
use pumpkin_world::chunk::{ChunkData, ChunkHeightmapType};
use std::sync::{Arc, Mutex, PoisonError};
use uuid::Uuid;

/// Vanilla `MapItemSavedData.MAP_SIZE`.
const MAP_SIZE: i32 = 128;
/// Vanilla `MapItemSavedData.HALF_MAP_SIZE`.
const HALF_MAP_SIZE: i32 = 64;
/// Vanilla `MapItemSavedData.MAX_SCALE`.
pub const MAX_SCALE: i8 = 4;
/// Vanilla's local `halfSize` in `isInsideMap` and `clampMapCoordinate`.
const HALF_SIZE: f32 = 63.0;

pub struct MapManager {
    pub maps: DashMap<i32, Arc<Mutex<MapData>>>,
}

impl Default for MapManager {
    fn default() -> Self {
        Self::new()
    }
}

impl MapManager {
    #[must_use]
    pub fn new() -> Self {
        Self {
            maps: DashMap::new(),
        }
    }

    #[must_use]
    pub fn get_map(&self, id: i32) -> Option<Arc<Mutex<MapData>>> {
        self.maps.get(&id).map(|m| m.clone())
    }

    /// Vanilla `ServerLevel.setMapData`.
    pub fn set_map_data(&self, id: i32, data: MapData) {
        self.maps.insert(id, Arc::new(Mutex::new(data)));
    }
}

/// Vanilla `MapColor.Brightness`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapColorBrightness {
    Low = 0,
    Normal = 1,
    High = 2,
    Lowest = 3,
}

impl MapColorBrightness {
    /// Vanilla `MapColor.getPackedId`.
    #[must_use]
    pub const fn packed_id(self, color: u8) -> u8 {
        (color << 2) | (self as u8 & 3)
    }
}

/// Vanilla `MapItemSavedData`. Banner and frame markers aren't ported.
pub struct MapData {
    pub scale: i8,
    pub locked: bool,
    pub tracking_position: bool,
    pub unlimited_tracking: bool,
    pub dimension: Dimension,
    pub center_x: i32,
    pub center_z: i32,
    pub colors: Box<[u8; 128 * 128]>,
    pub decorations: IndexMap<String, MapDecoration>,
    carried_by: IndexMap<Uuid, HoldingPlayer>,
}

impl MapData {
    fn new(
        center_x: i32,
        center_z: i32,
        scale: i8,
        tracking_position: bool,
        unlimited_tracking: bool,
        locked: bool,
        dimension: Dimension,
    ) -> Self {
        Self {
            scale,
            locked,
            tracking_position,
            unlimited_tracking,
            dimension,
            center_x,
            center_z,
            colors: Box::new([0; 128 * 128]),
            decorations: IndexMap::new(),
            carried_by: IndexMap::new(),
        }
    }

    /// Vanilla `MapItemSavedData.createFresh`: snaps the center to the grid of maps at this scale.
    #[must_use]
    pub fn create_fresh(
        origin_x: i32,
        origin_z: i32,
        scale: i8,
        tracking_position: bool,
        unlimited_tracking: bool,
        dimension: Dimension,
    ) -> Self {
        let size = MAP_SIZE << scale;
        let center = |origin: i32| {
            (origin + HALF_MAP_SIZE).div_euclid(size) * size + size / 2 - HALF_MAP_SIZE
        };
        Self::new(
            center(origin_x),
            center(origin_z),
            scale,
            tracking_position,
            unlimited_tracking,
            false,
            dimension,
        )
    }

    /// Vanilla `MapItemSavedData.locked`.
    #[must_use]
    pub fn locked(&self) -> Self {
        let mut result = Self::new(
            self.center_x,
            self.center_z,
            self.scale,
            self.tracking_position,
            self.unlimited_tracking,
            true,
            self.dimension.clone(),
        );
        result.decorations.clone_from(&self.decorations);
        *result.colors = *self.colors;
        result
    }

    /// Vanilla `MapItemSavedData.scaled`.
    #[must_use]
    pub fn scaled(&self) -> Self {
        Self::create_fresh(
            self.center_x,
            self.center_z,
            (self.scale + 1).clamp(0, MAX_SCALE),
            self.tracking_position,
            self.unlimited_tracking,
            self.dimension.clone(),
        )
    }

    /// Vanilla `MapItemSavedData.getHoldingPlayer`.
    fn holding_player(&mut self, player: &Player) -> &mut HoldingPlayer {
        self.carried_by
            .entry(player.gameprofile.id)
            .or_insert_with(|| HoldingPlayer::new(player.gameprofile.name.clone()))
    }

    /// Vanilla `MapItemSavedData.tickCarriedBy`.
    pub fn tick_carried_by(&mut self, ticking_player: &Player, stack: &ItemStack, server: &Server) {
        let ticking_id = ticking_player.gameprofile.id;
        self.holding_player(ticking_player);

        let mut i = 0;
        while let Some((&id, holding_player)) = self.carried_by.get_index(i) {
            let name = holding_player.name.clone();
            let found = if id == ticking_id {
                None
            } else {
                server.get_player_by_uuid(id)
            };
            let other = if id == ticking_id {
                Some(ticking_player)
            } else {
                found.as_deref()
            };
            if let Some(other) = other.filter(|other| {
                !other.living_entity.entity.is_removed()
                    && other
                        .inventory()
                        .contains_any_predicate(&|candidate| map_matches(stack, candidate))
            }) {
                let world = other.world();
                if world.dimension == self.dimension && self.tracking_position {
                    let pos = other.position();
                    self.add_decoration(
                        MapDecorationType::PLAYER.id as i32,
                        Some(world.get_world_age()),
                        name.clone(),
                        pos.x,
                        pos.z,
                        f64::from(other.living_entity.entity.yaw.load()),
                        None,
                    );
                }
            } else {
                self.carried_by.shift_remove_index(i);
                self.remove_decoration(&name);
            }

            if id != ticking_id && other.is_some_and(has_map_invisibility_item_equipped) {
                self.remove_decoration(&name);
            }
            // Vanilla advances even after a removal, skipping the holder shifted into this index.
            i += 1;
        }
    }

    /// Vanilla `MapItemSavedData.removeDecoration`.
    fn remove_decoration(&mut self, key: &str) {
        self.decorations.shift_remove(key);
        self.set_decorations_dirty();
    }

    /// Vanilla `MapItemSavedData.addDecoration`. `game_time` is `None` where vanilla has no level.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors vanilla addDecoration parameters"
    )]
    fn add_decoration(
        &mut self,
        icon_type: i32,
        game_time: Option<i64>,
        key: String,
        x: f64,
        z: f64,
        y_rot: f64,
        display_name: Option<String>,
    ) {
        let scaling = (1 << self.scale) as f32;
        let x_delta = (x - f64::from(self.center_x)) as f32 / scaling;
        let y_delta = (z - f64::from(self.center_z)) as f32 / scaling;
        let Some(icon_type) = self.calculate_decoration_type(icon_type, x_delta, y_delta) else {
            self.remove_decoration(&key);
            return;
        };
        let decoration = MapDecoration {
            icon_type,
            x: clamp_map_coordinate(x_delta),
            z: clamp_map_coordinate(y_delta),
            direction: self.calculate_rotation(game_time, y_rot) & 15,
            display_name,
        };
        if self.decorations.insert(key, decoration.clone()) != Some(decoration) {
            self.set_decorations_dirty();
        }
    }

    /// The type half of vanilla `MapItemSavedData.calculateDecorationLocationAndType`.
    fn calculate_decoration_type(&self, icon_type: i32, x_delta: f32, y_delta: f32) -> Option<i32> {
        if is_inside_map(x_delta, y_delta) {
            Some(icon_type)
        } else if icon_type == MapDecorationType::PLAYER.id as i32 {
            self.decoration_type_for_player_outside_map(x_delta, y_delta)
        } else {
            self.unlimited_tracking.then_some(icon_type)
        }
    }

    /// Vanilla `MapItemSavedData.decorationTypeForPlayerOutsideMap`.
    fn decoration_type_for_player_outside_map(&self, x_delta: f32, y_delta: f32) -> Option<i32> {
        const RANGE_LIMIT: f32 = 320.0;
        if x_delta.abs() < RANGE_LIMIT && y_delta.abs() < RANGE_LIMIT {
            Some(MapDecorationType::PLAYER_OFF_MAP.id as i32)
        } else {
            self.unlimited_tracking
                .then_some(MapDecorationType::PLAYER_OFF_LIMITS.id as i32)
        }
    }

    /// Vanilla `MapItemSavedData.calculateRotation`.
    fn calculate_rotation(&self, game_time: Option<i64>, y_rot: f64) -> i8 {
        if let Some(game_time) = game_time
            && self.dimension == Dimension::THE_NETHER
        {
            let s = (game_time / 10) as i32;
            let spin = s
                .wrapping_mul(s)
                .wrapping_mul(34_187_121)
                .wrapping_add(s.wrapping_mul(121));
            return ((spin >> 15) & 15) as i8;
        }
        let adjusted_y_rot = if y_rot < 0.0 {
            y_rot - 8.0
        } else {
            y_rot + 8.0
        };
        (adjusted_y_rot * 16.0 / 360.0) as i32 as i8
    }

    /// Vanilla `MapItemSavedData.getUpdatePacket`.
    pub fn get_update_packet(&mut self, player: Uuid) -> Option<MapUpdate> {
        let holding_player = self.carried_by.get_mut(&player)?;
        let patch = holding_player.dirty_data.then(|| {
            holding_player.dirty_data = false;
            holding_player.create_patch(&*self.colors)
        });

        let mut send_decorations = false;
        if holding_player.dirty_decorations {
            send_decorations = holding_player.tick % 5 == 0;
            holding_player.tick = holding_player.tick.wrapping_add(1);
        }
        let decorations = send_decorations.then(|| {
            holding_player.dirty_decorations = false;
            self.decorations.values().cloned().collect()
        });

        (patch.is_some() || decorations.is_some()).then_some(MapUpdate { decorations, patch })
    }

    /// Vanilla `MapItemSavedData.setDecorationsDirty`.
    fn set_decorations_dirty(&mut self) {
        for holding_player in self.carried_by.values_mut() {
            holding_player.dirty_decorations = true;
        }
    }

    /// Vanilla `MapItemSavedData.updateColor`.
    pub fn update_color(&mut self, x: usize, y: usize, color: u8) -> bool {
        if self.colors[x + y * MAP_SIZE as usize] == color {
            return false;
        }
        self.set_color(x, y, color);
        true
    }

    /// Vanilla `MapItemSavedData.setColor`.
    pub fn set_color(&mut self, x: usize, y: usize, color: u8) {
        self.colors[x + y * MAP_SIZE as usize] = color;
        for holding_player in self.carried_by.values_mut() {
            holding_player.mark_colors_dirty(x, y);
        }
    }

    /// Vanilla `MapItem.update`, skipping unloaded chunks instead of loading them.
    pub fn update(&mut self, player: &Player) {
        let world = player.world();
        if world.dimension != self.dimension {
            return;
        }
        let scale = 1 << self.scale;
        let center_x = self.center_x;
        let center_z = self.center_z;
        let pos = player.position();
        let player_img_x = (pos.x - f64::from(center_x)).floor() as i32 / scale + HALF_MAP_SIZE;
        let player_img_y = (pos.z - f64::from(center_z)).floor() as i32 / scale + HALF_MAP_SIZE;
        let has_ceiling = world.dimension.has_ceiling;
        let mut radius = MAP_SIZE / scale;
        if has_ceiling {
            radius /= 2;
        }

        let holding_player = self.holding_player(player);
        holding_player.step = holding_player.step.wrapping_add(1);
        let step = holding_player.step;
        let min_y = world.dimension.min_y;
        let mut found_consecutive_changes = false;

        for img_x in player_img_x - radius + 1..player_img_x + radius {
            if (img_x & 15) != (step & 15) && !found_consecutive_changes {
                continue;
            }
            found_consecutive_changes = false;
            let mut previous_average_area_height = 0.0;

            for img_y in player_img_y - radius - 1..player_img_y + radius {
                if !(0..MAP_SIZE).contains(&img_x) || !(-1..MAP_SIZE).contains(&img_y) {
                    continue;
                }
                let distance_to_player_sqr =
                    (img_x - player_img_x).pow(2) + (img_y - player_img_y).pow(2);
                let dither_black = distance_to_player_sqr > (radius - 2) * (radius - 2);
                let averaging_area_min_x = (center_x / scale + img_x - HALF_MAP_SIZE) * scale;
                let averaging_area_min_z = (center_z / scale + img_y - HALF_MAP_SIZE) * scale;
                let chunk_pos = Vector2::new(averaging_area_min_x >> 4, averaging_area_min_z >> 4);
                let Some((color, water_depth, average_area_height)) =
                    world.level.read_chunk_sync(&chunk_pos, |chunk| {
                        if has_ceiling {
                            (
                                ceiling_color(averaging_area_min_x, averaging_area_min_z),
                                0,
                                100.0,
                            )
                        } else {
                            sample_averaging_area(
                                chunk,
                                averaging_area_min_x,
                                averaging_area_min_z,
                                scale,
                                min_y,
                            )
                        }
                    })
                else {
                    continue;
                };

                let parity = (img_x + img_y) & 1;
                let brightness = if color == MapColor::WATER.id {
                    water_brightness(water_depth, parity)
                } else {
                    terrain_brightness(
                        average_area_height - previous_average_area_height,
                        scale,
                        parity,
                    )
                };
                previous_average_area_height = average_area_height;
                if img_y >= 0
                    && distance_to_player_sqr < radius * radius
                    && (!dither_black || parity != 0)
                {
                    found_consecutive_changes |= self.update_color(
                        img_x as usize,
                        img_y as usize,
                        brightness.packed_id(color),
                    );
                }
            }
        }
    }
}

/// Vanilla `MapItemSavedData.HoldingPlayer`.
struct HoldingPlayer {
    /// Key of this player's decoration, vanilla `getPlainTextName`.
    name: String,
    dirty_data: bool,
    min_dirty_x: usize,
    min_dirty_y: usize,
    max_dirty_x: usize,
    max_dirty_y: usize,
    dirty_decorations: bool,
    tick: i32,
    step: i32,
}

impl HoldingPlayer {
    const fn new(name: String) -> Self {
        Self {
            name,
            dirty_data: true,
            min_dirty_x: 0,
            min_dirty_y: 0,
            max_dirty_x: MAP_SIZE as usize - 1,
            max_dirty_y: MAP_SIZE as usize - 1,
            dirty_decorations: true,
            tick: 0,
            step: 0,
        }
    }

    /// Vanilla `HoldingPlayer.createPatch`.
    fn create_patch(&self, colors: &[u8]) -> MapPatch {
        let width = self.max_dirty_x + 1 - self.min_dirty_x;
        let height = self.max_dirty_y + 1 - self.min_dirty_y;
        let mut map_colors = Vec::with_capacity(width * height);
        for y in self.min_dirty_y..=self.max_dirty_y {
            let row = y * MAP_SIZE as usize;
            map_colors.extend_from_slice(&colors[row + self.min_dirty_x..=row + self.max_dirty_x]);
        }
        MapPatch {
            start_x: self.min_dirty_x as u8,
            start_y: self.min_dirty_y as u8,
            width: width as u8,
            height: height as u8,
            map_colors,
        }
    }

    /// Vanilla `HoldingPlayer.markColorsDirty`.
    fn mark_colors_dirty(&mut self, x: usize, y: usize) {
        if self.dirty_data {
            self.min_dirty_x = self.min_dirty_x.min(x);
            self.min_dirty_y = self.min_dirty_y.min(y);
            self.max_dirty_x = self.max_dirty_x.max(x);
            self.max_dirty_y = self.max_dirty_y.max(y);
        } else {
            self.dirty_data = true;
            self.min_dirty_x = x;
            self.min_dirty_y = y;
            self.max_dirty_x = x;
            self.max_dirty_y = y;
        }
    }
}

/// The contents of vanilla's `ClientboundMapItemDataPacket` for one holder.
pub struct MapUpdate {
    pub decorations: Option<Vec<MapDecoration>>,
    pub patch: Option<MapPatch>,
}

/// Vanilla `MapItemSavedData.MapPatch`.
pub struct MapPatch {
    pub start_x: u8,
    pub start_y: u8,
    pub width: u8,
    pub height: u8,
    pub map_colors: Vec<u8>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct MapDecoration {
    pub icon_type: i32,
    pub x: i8,
    pub z: i8,
    pub direction: i8,
    pub display_name: Option<String>,
}

/// Vanilla `MapItemSavedData.mapMatcher`.
fn map_matches(map_stack: &ItemStack, stack: &ItemStack) -> bool {
    let map_id = |stack: &ItemStack| stack.get_data_component::<MapIdImpl>().map(|id| id.id);
    stack.item.id == map_stack.item.id && map_id(stack) == map_id(map_stack)
}

/// Vanilla `MapItemSavedData.hasMapInvisibilityItemEquipped`.
fn has_map_invisibility_item_equipped(player: &Player) -> bool {
    player
        .inventory()
        .entity_equipment
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .equipment
        .iter()
        .any(|(slot, stack)| {
            slot.slot_type() != EquipmentType::Hand
                && stack
                    .item
                    .has_tag(&tag::Item::MINECRAFT_MAP_INVISIBILITY_EQUIPMENT)
        })
}

/// Vanilla `MapItemSavedData.isInsideMap`.
fn is_inside_map(x_delta: f32, y_delta: f32) -> bool {
    (-HALF_SIZE..=HALF_SIZE).contains(&x_delta) && (-HALF_SIZE..=HALF_SIZE).contains(&y_delta)
}

/// Vanilla `MapItemSavedData.clampMapCoordinate`.
fn clamp_map_coordinate(delta_from_center: f32) -> i8 {
    if delta_from_center <= -HALF_SIZE {
        i8::MIN
    } else if delta_from_center >= HALF_SIZE {
        i8::MAX
    } else {
        (f64::from(delta_from_center * 2.0) + 0.5) as i8
    }
}

/// The `hasCeiling` branch of `MapItem.update`.
fn ceiling_color(x: i32, z: i32) -> u8 {
    let mut ceiling_noise = x.wrapping_add(z.wrapping_mul(231_871));
    ceiling_noise = ceiling_noise
        .wrapping_mul(ceiling_noise)
        .wrapping_mul(31_287_121)
        .wrapping_add(ceiling_noise.wrapping_mul(11));
    if (ceiling_noise >> 20) & 1 == 0 {
        Block::DIRT.map_color
    } else {
        Block::STONE.map_color
    }
}

/// The column loop of `MapItem.update`: most common color, average water depth, average height.
fn sample_averaging_area(
    chunk: &ChunkData,
    min_x: i32,
    min_z: i32,
    scale: i32,
    min_y: i32,
) -> (u8, i32, f64) {
    // Vanilla's `LinkedHashMultiset`: ties go to the color seen first.
    let mut color_count: Vec<(u8, u32)> = Vec::new();
    let mut water_depth = 0;
    let mut average_area_height = 0.0;
    for x in min_x..min_x + scale {
        for z in min_z..min_z + scale {
            let block_at = |y: i32| {
                chunk
                    .section
                    .get_block_absolute_y((x & 15) as usize, y, (z & 15) as usize)
                    .map_or(Block::AIR.default_state, BlockStateId::to_state)
            };
            // Pumpkin's heightmap gives the top block; vanilla's `getHeight` is one above it.
            let mut column_y = chunk
                .heightmap
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(ChunkHeightmapType::WorldSurface, x, z, min_y)
                + 2;
            let state = if column_y <= min_y {
                Block::BEDROCK.default_state
            } else {
                let mut state;
                loop {
                    column_y -= 1;
                    state = block_at(column_y);
                    if map_color(state) != MapColor::NONE_0.id || column_y <= min_y {
                        break;
                    }
                }
                if column_y > min_y && state.is_liquid() {
                    let mut solid_y = column_y - 1;
                    loop {
                        let below = block_at(solid_y);
                        solid_y -= 1;
                        water_depth += 1;
                        if solid_y <= min_y || !below.is_liquid() {
                            break;
                        }
                    }
                    state = correct_state_for_fluid_block(state);
                }
                state
            };

            average_area_height += f64::from(column_y) / f64::from(scale * scale);
            let color = map_color(state);
            match color_count.iter_mut().find(|(seen, _)| *seen == color) {
                Some((_, count)) => *count += 1,
                None => color_count.push((color, 1)),
            }
        }
    }
    water_depth /= scale * scale;
    let (color, _) = color_count
        .into_iter()
        .fold((MapColor::NONE_0.id, 0), |best, entry| {
            if entry.1 > best.1 { entry } else { best }
        });
    (color, water_depth, average_area_height)
}

const fn map_color(state: &BlockState) -> u8 {
    state.id.to_block().map_color
}

/// Vanilla `MapItem.getCorrectStateForFluidBlock`.
fn correct_state_for_fluid_block(state: &'static BlockState) -> &'static BlockState {
    if state.is_liquid() && !state.is_side_solid(BlockDirection::Up) {
        Fluid::fluid_state_of(state.id).1.block_state_id.to_state()
    } else {
        state
    }
}

/// The water branch of the brightness choice in `MapItem.update`.
fn water_brightness(water_depth: i32, parity: i32) -> MapColorBrightness {
    let diff = f64::from(water_depth) * 0.1 + f64::from(parity) * 0.2;
    if diff < 0.5 {
        MapColorBrightness::High
    } else if diff > 0.9 {
        MapColorBrightness::Low
    } else {
        MapColorBrightness::Normal
    }
}

/// The height-difference branch of the brightness choice in `MapItem.update`.
fn terrain_brightness(height_delta: f64, scale: i32, parity: i32) -> MapColorBrightness {
    let diff = height_delta * 4.0 / f64::from(scale + 4) + (f64::from(parity) - 0.5) * 0.4;
    if diff > 0.6 {
        MapColorBrightness::High
    } else if diff < -0.6 {
        MapColorBrightness::Low
    } else {
        MapColorBrightness::Normal
    }
}

/// Vanilla `MapItem.createNewSavedData`, returning the new map id.
pub fn create_new_saved_data(
    server: &Server,
    origin_x: i32,
    origin_z: i32,
    scale: i8,
    tracking_position: bool,
    unlimited_tracking: bool,
    dimension: Dimension,
) -> i32 {
    let map_id = server.next_map_id();
    server.map_manager.set_map_data(
        map_id,
        MapData::create_fresh(
            origin_x,
            origin_z,
            scale,
            tracking_position,
            unlimited_tracking,
            dimension,
        ),
    );
    map_id
}

/// Vanilla `MapItem.create` with unlimited tracking followed by
/// `MapItemSavedData.addTargetDecoration`, returning the new map id.
pub fn create_exploration_map(
    server: &Server,
    dimension: Dimension,
    target: BlockPos,
    scale: i8,
    icon_type: i32,
) -> i32 {
    let mut map = MapData::create_fresh(target.0.x, target.0.z, scale, true, true, dimension);
    // Vanilla keeps the target in the item's `map_decorations` and copies it in on the first
    // `tickCarriedBy`. Pumpkin doesn't carry that component, so it goes in here.
    map.add_decoration(
        icon_type,
        None,
        "+".to_owned(),
        f64::from(target.0.x),
        f64::from(target.0.z),
        180.0,
        None,
    );
    let map_id = server.next_map_id();
    server.map_manager.set_map_data(map_id, map);
    map_id
}

/// Resolves `minecraft:map_post_processing` (`MapItem.onCraftedPostProcess`) on a crafted map stack.
pub fn resolve_map_post_processing(stack: &mut ItemStack, server: &Server) -> bool {
    use pumpkin_data::data_component::DataComponent;
    use pumpkin_data::data_component_impl::{MapPostProcessing, MapPostProcessingImpl};

    let Some(post) = stack
        .get_data_component::<MapPostProcessingImpl>()
        .and_then(|p| p.processing)
    else {
        return false;
    };
    let Some(orig_id) = stack.get_data_component::<MapIdImpl>().map(|m| m.id) else {
        return false;
    };
    let Some(orig_arc) = server.map_manager.get_map(orig_id) else {
        return false;
    };
    let Ok(orig) = orig_arc.try_lock() else {
        return false;
    };
    let new_data = match post {
        MapPostProcessing::Scale => orig.scaled(),
        MapPostProcessing::Lock => orig.locked(),
    };
    let new_id = server.next_map_id();
    server.map_manager.set_map_data(new_id, new_data);
    stack
        .patch
        .retain(|(id, _)| *id != DataComponent::MapPostProcessing);
    stack.set_data_component(MapIdImpl { id: new_id });
    true
}

#[cfg(test)]
mod tests {
    use super::{MapColorBrightness, terrain_brightness, water_brightness};

    #[test]
    fn brightness_follows_vanilla_double_rounding() {
        // 7 * 0.1 + 0.2 rounds above 0.9 in doubles, 9 * 0.1 doesn't.
        assert_eq!(water_brightness(4, 0), MapColorBrightness::High);
        assert_eq!(water_brightness(3, 1), MapColorBrightness::Normal);
        assert_eq!(water_brightness(7, 1), MapColorBrightness::Low);
        assert_eq!(water_brightness(9, 0), MapColorBrightness::Normal);
        assert_eq!(water_brightness(10, 0), MapColorBrightness::Low);
        // A one block step at scale 1 lands on 0.6000000000000001 or exactly 1.0.
        assert_eq!(terrain_brightness(1.0, 1, 0), MapColorBrightness::High);
        assert_eq!(terrain_brightness(0.0, 1, 1), MapColorBrightness::Normal);
        assert_eq!(terrain_brightness(-1.0, 1, 1), MapColorBrightness::Low);
        assert_eq!(terrain_brightness(1.0, 2, 0), MapColorBrightness::Normal);
        // Vanilla `MapColor.WATER` (id 12) at `Brightness.HIGH`.
        assert_eq!(MapColorBrightness::High.packed_id(12), 50);
    }
}
