//! Far terrain for Horizon clients (`horizon:lod`).
use std::sync::Arc;

use pumpkin_data::{
    Block, BlockStateId,
    biome::Biome,
    chunk::ChunkStatus,
    fluid::Fluid,
    tag::{Block as BlockTag, Taggable},
};
use pumpkin_util::math::vector2::Vector2;
use rustc_hash::FxHashMap;

use crate::{
    chunk::{
        ChunkData,
        io::{FileIO, LoadedData},
    },
    chunk_system::{
        Chunk, chunk_state::StagedChunkEnum, generation_cache::SurfaceBiomeNeighborhood,
    },
    generation::{generator::WorldGenerator, proto_chunk::ProtoChunk},
    level::Level,
};

/// Columns on a tile's side.
pub const SIDE: usize = 16;
/// Horizon refuses a tile past 16384 spans; 64 a column keeps every tile under that.
const MAX_COLUMN_SPANS: usize = 64;
/// Full sky light, no block light, in Horizon's packing (sky << 4 | block << 12).
const SKY_LIT: u16 = 0xF0;

/// A half-open run of one block state; gaps between runs are air.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub min: i16,
    pub max: i16,
    pub state: BlockStateId,
    pub biome: u8,
    pub light: u16,
}

/// The top solid face and the fluid above it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Surface {
    pub height: i32,
    pub state: BlockStateId,
    pub water: Option<(i32, BlockStateId)>,
    pub biome: u8,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Column {
    pub surface: Option<Surface>,
    pub spans: Vec<Span>,
}

/// The `SIDE` x `SIDE` columns `stride` blocks apart from block (`x`, `z`), rows along x.
pub async fn sample_tile(level: &Arc<Level>, x: i32, z: i32, stride: i32) -> Vec<Column> {
    let mut by_chunk: FxHashMap<Vector2<i32>, Vec<usize>> = FxHashMap::default();
    for i in 0..SIDE * SIDE {
        let bx = x + (i % SIDE) as i32 * stride;
        let bz = z + (i / SIDE) as i32 * stride;
        by_chunk
            .entry(Vector2::new(bx >> 4, bz >> 4))
            .or_default()
            .push(i);
    }

    let mut chunks: FxHashMap<Vector2<i32>, Arc<ChunkData>> = FxHashMap::default();
    let mut unloaded = Vec::new();
    for &pos in by_chunk.keys() {
        match level.loaded_chunks.get(&pos) {
            Some(chunk) => {
                chunks.insert(pos, chunk.value().clone());
            }
            None => unloaded.push(pos),
        }
    }
    if !unloaded.is_empty() {
        // Capacity for every reply, so the reader never waits on this receiver.
        let (tx, mut rx) = tokio::sync::mpsc::channel(unloaded.len());
        level
            .chunk_saver
            .fetch_chunks(&level.level_folder, &unloaded, tx)
            .await;
        while let Ok(data) = rx.try_recv() {
            if let LoadedData::Loaded(chunk) = data
                && chunk.status == ChunkStatus::Full
            {
                chunks.insert(Vector2::new(chunk.x, chunk.z), chunk);
            }
        }
    }

    let generator = level.world_gen();
    let (tx, rx) = tokio::sync::oneshot::channel();
    rayon::spawn(move || {
        let mut columns = vec![Column::default(); SIDE * SIDE];
        for (pos, indices) in by_chunk {
            let local = |i: usize| {
                let bx = x + (i % SIDE) as i32 * stride;
                let bz = z + (i / SIDE) as i32 * stride;
                ((bx & 15) as usize, (bz & 15) as usize)
            };
            if let Some(chunk) = chunks.get(&pos) {
                for i in indices {
                    let (lx, lz) = local(i);
                    columns[i] = chunk_column(chunk, lx, lz);
                }
            } else if let Some(chunk) = generate_to_surface(&generator, pos) {
                for i in indices {
                    let (lx, lz) = local(i);
                    columns[i] = proto_column(&chunk, lx, lz);
                }
            }
        }
        let _ = tx.send(columns);
    });
    rx.await.unwrap_or_default()
}

fn chunk_column(chunk: &ChunkData, x: usize, z: usize) -> Column {
    let sections = &chunk.section;
    let min_y = sections.min_y;
    build_column(
        min_y,
        min_y + sections.count as i32 * 16,
        |y| {
            sections
                .get_block_absolute_y(x, y, z)
                .unwrap_or(BlockStateId::AIR)
        },
        |y| {
            sections
                .get_rough_biome_absolute_y(x, y, z)
                .unwrap_or(Biome::PLAINS.id)
        },
    )
}

fn proto_column(chunk: &ProtoChunk, x: usize, z: usize) -> Column {
    let min_y = i32::from(chunk.bottom_y());
    let (x, z) = (x as i32, z as i32);
    build_column(
        min_y,
        min_y + i32::from(chunk.height()),
        |y| chunk.get_block_state_raw(x, y - min_y, z),
        |y| chunk.get_biome_id(x >> 2, y >> 2, z >> 2),
    )
}

fn generate_to_surface(generator: &WorldGenerator, pos: Vector2<i32>) -> Option<ProtoChunk> {
    let WorldGenerator::Noise(noise) = generator else {
        return None;
    };
    let mut biomes = SurfaceBiomeNeighborhood::new(pos.x, pos.y);
    let mut center = None;
    for chunk_x in pos.x - 1..=pos.x + 1 {
        for chunk_z in pos.y - 1..=pos.y + 1 {
            let mut chunk = ProtoChunk::new(chunk_x, chunk_z, generator);
            chunk.step_to_biomes(noise);
            let chunk = Chunk::Proto(Box::new(chunk));
            biomes.push_chunk(&chunk);
            if chunk_x == pos.x && chunk_z == pos.y {
                center = Some(chunk);
            }
        }
    }
    let Some(Chunk::Proto(mut chunk)) = center else {
        return None;
    };
    // ponytail: no structure starts, so far terrain has no beardifier terrain around structures.
    chunk.stage = StagedChunkEnum::StructureReferences;
    chunk.step_to_noise(noise);
    chunk.step_to_surface(noise, &biomes);
    Some(*chunk)
}

/// Blocks holding water (kelp, waterlogged stairs) draw as water so the sea has no holes.
fn far_block(state: BlockStateId) -> Option<BlockStateId> {
    let block_state = state.to_state();
    if block_state.is_air() {
        return None;
    }
    if block_state.is_solid_render()
        || block_state.is_full_cube()
        || state.to_block().has_tag(&BlockTag::MINECRAFT_LEAVES)
    {
        return Some(state);
    }
    if block_state.is_liquid() {
        return Some(if Fluid::from_state_id(state).is_some() {
            state
        } else {
            Block::WATER.default_state.id
        });
    }
    None
}

fn build_column(
    min_y: i32,
    max_y: i32,
    block: impl Fn(i32) -> BlockStateId,
    biome: impl Fn(i32) -> u8,
) -> Column {
    let mut spans: Vec<Span> = Vec::new();
    for y in min_y..max_y {
        let Some(state) = far_block(block(y)) else {
            continue;
        };
        match spans.last_mut() {
            Some(last) if i32::from(last.max) == y && last.state == state => last.max += 1,
            // ponytail: everything sky lit; reading chunk light only matters for caves seen from afar.
            _ => spans.push(Span {
                min: y as i16,
                max: (y + 1) as i16,
                state,
                biome: 0,
                light: SKY_LIT | (u16::from(state.to_state().luminance) << 12),
            }),
        }
    }

    let mut water = None;
    let mut surface = None;
    for span in spans.iter().rev() {
        if Fluid::from_state_id(span.state).is_some() {
            water.get_or_insert((i32::from(span.max), span.state));
        } else {
            let height = i32::from(span.max);
            surface = Some(Surface {
                height,
                state: span.state,
                water,
                biome: biome(height - 1),
            });
            break;
        }
    }
    if surface.is_none()
        && let Some((height, _)) = water
    {
        surface = Some(Surface {
            height: min_y,
            state: BlockStateId::AIR,
            water,
            biome: biome(height - 1),
        });
    }

    // Tints only show on top, so every span takes the surface's biome.
    let column_biome = surface.map_or(Biome::PLAINS.id, |s| s.biome);
    for span in &mut spans {
        span.biome = column_biome;
    }
    if spans.len() > MAX_COLUMN_SPANS {
        spans.drain(..spans.len() - MAX_COLUMN_SPANS);
    }
    Column { surface, spans }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_finds_the_sea_floor_and_keeps_kelp_as_water() {
        let stone = Block::STONE.default_state.id;
        let water = Block::WATER.default_state.id;
        let kelp = Block::KELP.default_state.id;
        let torch = Block::TORCH.default_state.id;
        let column = build_column(
            0,
            20,
            |y| match y {
                0..10 => stone,
                10 => kelp,
                11..15 => water,
                15 => torch,
                _ => BlockStateId::AIR,
            },
            |_| Biome::OCEAN.id,
        );
        assert_eq!(column.spans.len(), 2);
        assert_eq!((column.spans[0].min, column.spans[0].max), (0, 10));
        assert_eq!((column.spans[1].min, column.spans[1].max), (10, 15));
        assert_eq!(column.spans[1].state, water);
        let surface = column.surface.unwrap();
        assert_eq!((surface.height, surface.state), (10, stone));
        assert_eq!(surface.water, Some((15, water)));
        assert_eq!(surface.biome, Biome::OCEAN.id);
    }

    #[test]
    fn column_spans_are_capped_from_the_bottom() {
        let stone = Block::STONE.default_state.id;
        let column = build_column(
            0,
            400,
            |y| if y % 2 == 0 { stone } else { BlockStateId::AIR },
            |_| 0,
        );
        assert_eq!(column.spans.len(), MAX_COLUMN_SPANS);
        assert_eq!(column.spans.last().unwrap().min, 398);
    }
}
