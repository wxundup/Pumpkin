use std::{
    collections::HashSet,
    sync::{Arc, atomic::Ordering},
};

use bytes::Bytes;
use pumpkin_data::{Block, BlockId, BlockStateId, packet::CURRENT_MC_VERSION};
use pumpkin_protocol::{
    ServerPacket,
    java::client::play::{CBlockUpdate, CMultiBlockUpdate},
    packet::MultiVersionJavaPacket,
    ser::NetworkReadExt,
};
use pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3};
use pumpkin_world::chunk::{ChunkData, palette::BlockPalette};

use super::JavaClient;
use crate::{entity::player::Player, world::World};

pub struct BlockMask {
    blocks: HashSet<BlockId>,
    visible: HashSet<BlockPos>,
}

const fn section_pos(chunk: &ChunkData, section: usize, index: usize) -> BlockPos {
    BlockPos::new(
        chunk.x * 16 + (index % 16) as i32,
        chunk.section.min_y + section as i32 * 16 + (index / 256) as i32,
        chunk.z * 16 + (index / 16 % 16) as i32,
    )
}

impl BlockMask {
    fn matches(&self, state: BlockStateId) -> bool {
        self.blocks.contains(&Block::from_state_id(state).id)
    }

    fn hidden(&self, pos: BlockPos, state: BlockStateId) -> bool {
        self.matches(state) && !self.visible.contains(&pos)
    }

    pub(super) fn filter_section(
        &self,
        chunk: &ChunkData,
        section: usize,
        palette: &BlockPalette,
    ) -> Option<BlockPalette> {
        if !palette.contains_matching(|state| self.matches(state)) {
            return None;
        }
        let mut result = palette.clone();
        for (idx, state) in palette.iter().enumerate() {
            if self.hidden(section_pos(chunk, section, idx), state) {
                result.set(
                    idx % 16,
                    idx / 256,
                    idx / 16 % 16,
                    Block::STONE.default_state.id,
                );
            }
        }
        Some(result)
    }

    pub(super) fn filter_update(&self, mut data: &[u8]) -> Option<Bytes> {
        let id = data.get_var_int().ok()?.0;
        let replacement = Block::STONE.default_state.id;
        if id == CBlockUpdate::to_id(CURRENT_MC_VERSION) {
            let pos = data.get_block_pos(&CURRENT_MC_VERSION).ok()?;
            let state = BlockStateId::new_or_air(u16::try_from(data.get_var_int().ok()?.0).ok()?);
            if self.hidden(pos, state) {
                let packet = CBlockUpdate::new(pos, i32::from(replacement.as_u16()).into());
                return JavaClient::serialize_packet_for_version(&packet, CURRENT_MC_VERSION).ok();
            }
        } else if id == CMultiBlockUpdate::to_id(CURRENT_MC_VERSION) {
            let mut header = data;
            header.get_i64_be().ok()?;
            if !(1..=4096).contains(&header.get_var_int().ok()?.0) {
                return None;
            }
            let mut packet = CMultiBlockUpdate::read(&mut data, &CURRENT_MC_VERSION).ok()?;
            let mut changed = false;
            for (pos, state) in &mut packet.updates {
                if self.hidden(*pos, *state) {
                    *state = replacement;
                    changed = true;
                }
            }
            if changed {
                return JavaClient::serialize_packet_for_version(&packet, CURRENT_MC_VERSION).ok();
            }
        }
        None
    }

    fn update_visible(
        &mut self,
        world: &World,
        eye: Vector3<f64>,
        show: u32,
        ray: u32,
        occluding: u32,
    ) {
        let center = BlockPos::floored_v(eye).0;
        let radius = show.max(ray) as i32;
        let mut candidates = Vec::new();
        for x in ((center.x - radius) >> 4)..=((center.x + radius) >> 4) {
            for z in ((center.z - radius) >> 4)..=((center.z + radius) >> 4) {
                let Some(chunk) = world.level.read_chunk_sync(&Vector2::new(x, z), Arc::clone)
                else {
                    continue;
                };
                let Ok(sections) = chunk.section.block_sections.read() else {
                    continue;
                };
                for (section, palette) in sections.iter().enumerate() {
                    let base = chunk.section.min_y + section as i32 * 16;
                    if base > center.y + radius
                        || base + 15 < center.y - radius
                        || !palette.contains_matching(|s| self.matches(s))
                    {
                        continue;
                    }
                    for (idx, state) in palette.iter().enumerate() {
                        if self.matches(state) {
                            candidates.push(section_pos(&chunk, section, idx));
                        }
                    }
                }
            }
        }
        // Raycasts read neighbouring chunks. Drop all section guards before taking another.
        for pos in candidates {
            if visible(world, eye, pos, show, ray, occluding) {
                self.visible.insert(pos);
            }
        }
    }
}

fn visible(
    world: &World,
    eye: Vector3<f64>,
    pos: BlockPos,
    show: u32,
    ray: u32,
    occluding: u32,
) -> bool {
    const STEP: f64 = 0.25;
    let delta = Vector3::new(
        f64::from(pos.0.x) + 0.5,
        f64::from(pos.0.y) + 0.5,
        f64::from(pos.0.z) + 0.5,
    ) - eye;
    let dist = delta.length();
    if dist <= f64::from(show) {
        return true;
    }
    if dist > f64::from(ray) {
        return false;
    }
    let step = delta.multiply(STEP / dist, STEP / dist, STEP / dist);
    let mut cur = eye;
    let mut covered = 0;
    let mut traveled = 0.;
    while traveled < dist - STEP {
        cur += step;
        if world
            .get_block_state_if_loaded(&BlockPos::floored_v(cur))
            .is_none_or(pumpkin_data::BlockState::can_occlude)
        {
            covered += 1;
            if covered >= occluding {
                return false;
            }
        }
        traveled += STEP;
    }
    true
}

impl Player {
    pub fn set_view_mask(
        &self,
        hide_health: bool,
        blocks: &[String],
        show: u32,
        ray: u32,
        occluding: u32,
    ) {
        self.hide_player_health
            .store(hide_health, Ordering::Relaxed);
        let world = self.world();
        let next = if blocks.is_empty() {
            None
        } else {
            let mut mask = BlockMask {
                blocks: blocks
                    .iter()
                    .take(256)
                    .filter_map(|name| Block::from_name(name).map(|b| b.id))
                    .collect(),
                visible: HashSet::new(),
            };
            mask.update_visible(
                &world,
                self.living_entity.entity.get_eye_pos(),
                show.clamp(1, 32),
                ray.clamp(1, 32),
                occluding.max(1),
            );
            Some(Arc::new(mask))
        };
        let previous = self.block_mask.swap(next.clone());
        let empty = HashSet::new();
        let old = previous.as_ref().map_or(&empty, |m| &m.visible);
        let new = next.as_ref().map_or(&empty, |m| &m.visible);
        for pos in old.symmetric_difference(new) {
            if let Some(state) = world.get_block_state_id_if_loaded(pos) {
                self.try_send_client_packet(&CBlockUpdate::new(
                    *pos,
                    i32::from(state.as_u16()).into(),
                ));
            }
        }
    }
}
