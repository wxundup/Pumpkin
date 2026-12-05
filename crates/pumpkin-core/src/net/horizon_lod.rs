//! Horizon's far terrain channel.
//!
//! The wire format follows `horizon-client/src/lod_net.rs` in horizon-rust/horizon, protocol
//! version 1.
use std::{
    sync::{Arc, LazyLock, Mutex, PoisonError},
    time::Instant,
};

use pumpkin_data::{biome::Biome, translation};
use pumpkin_protocol::{
    codec::var_int::VarInt,
    ser::{NetworkReadExt, NetworkWriteExt, ReadingError, WritingError},
};
use pumpkin_util::{math::vector3::Vector3, text::TextComponent};
use pumpkin_world::lod::{Column, SIDE, sample_tile};
use rustc_hash::FxHashMap;
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::{entity::player::Player, net::DisconnectReason, server::Server};

pub const CHANNEL: &str = "horizon:lod";
const VERSION: i32 = 1;
/// The farthest a Horizon client draws far terrain, in chunks.
pub const MAX_DISTANCE: u32 = 1024;
const IN_FLIGHT: u32 = 8;
const PER_SECOND: u32 = 64;
/// Requests past the rate a client may bunch up: the network groups what the client spaced out.
const BURST: f64 = 4.0 * PER_SECOND as f64;
/// Requests a Horizon client never sends before the player is kicked.
const STRIKES: u32 = 64;
/// Chunks past the distance a tile may be, for a player who moved since asking.
const SLACK: u32 = 8;
const MAX_REPLY: usize = 512 * 1024;
const MAX_BIOMES: usize = 256;

struct Limits {
    tokens: f64,
    at: Instant,
    in_flight: u32,
    strikes: u32,
}

static PLAYERS: LazyLock<Mutex<FxHashMap<Uuid, Limits>>> = LazyLock::new(Mutex::default);
// ponytail: a quarter of the cores sample tiles, sized once; make it configurable if hosts ask.
static SAMPLERS: LazyLock<Semaphore> = LazyLock::new(|| {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    Semaphore::new((cores / 4).max(1))
});

/// The payload offering far terrain out to `distance` chunks, sent while the client configures.
pub fn offer(distance: u32) -> Result<Vec<u8>, WritingError> {
    let mut data = Vec::new();
    data.write_var_int(&VarInt(VERSION))?;
    data.write_var_int(&VarInt(distance.min(MAX_DISTANCE) as i32))?;
    data.write_var_int(&VarInt(IN_FLIGHT as i32))?;
    data.write_var_int(&VarInt(PER_SECOND as i32))?;
    Ok(data)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Request {
    id: i32,
    x: i32,
    z: i32,
    stride: i32,
}

impl Request {
    fn decode(mut data: &[u8]) -> Result<Self, ReadingError> {
        let request = Self {
            id: data.get_var_int()?.0,
            x: data.get_i32_be()?,
            z: data.get_i32_be()?,
            stride: data.get_var_int()?.0,
        };
        // Reduced far detail: the server samples the same either way.
        data.get_bool()?;
        if !data.is_empty() {
            return Err(ReadingError::TooLarge("horizon:lod request".to_string()));
        }
        Ok(request)
    }

    fn allowed(&self, distance: u32, position: Vector3<f64>) -> bool {
        let coarsest = distance.next_power_of_two().min(MAX_DISTANCE) as i32;
        if distance == 0
            || self.stride < 1
            || self.stride > coarsest
            || self.stride.count_ones() != 1
        {
            return false;
        }
        let size = self.stride * SIDE as i32;
        if self.x.rem_euclid(size) != 0 || self.z.rem_euclid(size) != 0 {
            return false;
        }
        let gap = |c: f64, lo: i32| {
            (f64::from(lo) - c)
                .max(c - f64::from(lo) - f64::from(size))
                .max(0.0)
        };
        let (dx, dz) = (gap(position.x, self.x), gap(position.z, self.z));
        let reach = f64::from((distance + SLACK) * 16);
        dx * dx + dz * dz <= reach * reach
    }
}

enum Verdict {
    Serve(Request),
    Refuse(i32),
    Ignore,
    Kick,
}

pub fn handle_request(server: &Arc<Server>, player: &Arc<Player>, data: &[u8]) {
    let distance = server
        .advanced_config
        .world
        .horizon_lod_distance
        .min(MAX_DISTANCE);
    if distance == 0 {
        return;
    }
    let verdict = admit(server, player, data, distance);
    match verdict {
        Verdict::Ignore => {}
        Verdict::Kick => player.kick(
            DisconnectReason::Kicked,
            &TextComponent::translate(translation::java::MULTIPLAYER_DISCONNECT_INVALID_PACKET, []),
        ),
        Verdict::Refuse(id) => {
            let player = player.clone();
            server.spawn_task(async move { send(&player, refusal(id)).await });
        }
        Verdict::Serve(request) => {
            let player = player.clone();
            server.spawn_task(async move {
                let level = player.world().level.clone();
                let reply = match SAMPLERS.acquire().await {
                    Ok(_permit) => {
                        let columns =
                            sample_tile(&level, request.x, request.z, request.stride).await;
                        encode_reply(request.id, &columns).unwrap_or_else(|_| refusal(request.id))
                    }
                    Err(_) => refusal(request.id),
                };
                send(&player, reply).await;
                if let Some(limits) = lock_players().get_mut(&player.gameprofile.id) {
                    limits.in_flight = limits.in_flight.saturating_sub(1);
                }
            });
        }
    }
}

fn lock_players() -> std::sync::MutexGuard<'static, FxHashMap<Uuid, Limits>> {
    PLAYERS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn admit(server: &Server, player: &Player, data: &[u8], distance: u32) -> Verdict {
    let now = Instant::now();
    let mut players = lock_players();
    if players.len() > server.get_player_count() + 8 {
        let online = server.get_all_players();
        players.retain(|id, _| online.iter().any(|p| p.gameprofile.id == *id));
    }
    let limits = players
        .entry(player.gameprofile.id)
        .or_insert_with(|| Limits {
            tokens: BURST,
            at: now,
            in_flight: 0,
            strikes: 0,
        });
    let elapsed = now.saturating_duration_since(limits.at).as_secs_f64();
    limits.tokens = (limits.tokens + elapsed * f64::from(PER_SECOND)).min(BURST);
    limits.at = now;
    let token = limits.tokens >= 1.0;
    if token {
        limits.tokens -= 1.0;
    }
    let request = match Request::decode(data) {
        Ok(request) if token => request,
        _ => {
            limits.strikes += 1;
            return if limits.strikes >= STRIKES {
                Verdict::Kick
            } else {
                Verdict::Ignore
            };
        }
    };
    if !request.allowed(distance, player.position()) || limits.in_flight >= IN_FLIGHT {
        return Verdict::Refuse(request.id);
    }
    limits.in_flight += 1;
    Verdict::Serve(request)
}

async fn send(player: &Player, data: Vec<u8>) {
    if let Some(java) = player.as_java() {
        java.send_custom_payload(CHANNEL, &data).await;
    }
}

fn refusal(id: i32) -> Vec<u8> {
    let mut data = Vec::new();
    // Writes to a Vec can't fail.
    let _ = data.write_var_int(&VarInt(id));
    let _ = data.write_u8(1);
    data
}

/// A reply the client would refuse (too big, too many biomes) goes out as a refusal.
fn encode_reply(id: i32, columns: &[Column]) -> Result<Vec<u8>, WritingError> {
    let mut palette: Vec<u8> = Vec::new();
    let mut local = |biome: u8| {
        let index = palette.iter().position(|&b| b == biome).unwrap_or_else(|| {
            palette.push(biome);
            palette.len() - 1
        });
        VarInt(index as i32)
    };
    let mut body = Vec::new();
    body.write_var_int(&VarInt(columns.len() as i32))?;
    for column in columns {
        match &column.surface {
            Some(surface) => {
                body.write_bool(true)?;
                body.write_i32_be(surface.height)?;
                body.write_var_int(&VarInt(i32::from(surface.state.as_u16())))?;
                match surface.water {
                    Some((height, state)) => {
                        body.write_bool(true)?;
                        body.write_i32_be(height)?;
                        body.write_var_int(&VarInt(i32::from(state.as_u16())))?;
                    }
                    None => body.write_bool(false)?,
                }
                body.write_var_int(&local(surface.biome))?;
            }
            None => body.write_bool(false)?,
        }
        body.write_var_int(&VarInt(column.spans.len() as i32))?;
        for span in &column.spans {
            body.write_i16_be(span.min)?;
            body.write_i16_be(span.max)?;
            body.write_var_int(&VarInt(i32::from(span.state.as_u16())))?;
            body.write_var_int(&local(span.biome))?;
            body.write_u16_be(span.light)?;
        }
    }
    if palette.len() > MAX_BIOMES {
        return Ok(refusal(id));
    }
    let mut data = Vec::new();
    data.write_var_int(&VarInt(id))?;
    data.write_u8(0)?;
    data.write_var_int(&VarInt(palette.len() as i32))?;
    for biome in palette {
        let name = Biome::from_id(biome).map_or("plains", |b| b.registry_id);
        data.write_string(&format!("minecraft:{name}"))?;
    }
    data.write_slice(&body)?;
    if data.len() > MAX_REPLY {
        return Ok(refusal(id));
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(x: i32, z: i32, stride: i32) -> Request {
        Request {
            id: 0,
            x,
            z,
            stride,
        }
    }

    // Same cases as Horizon's `only_tiles_within_the_distance_are_served`.
    #[test]
    fn only_tiles_within_the_distance_are_served() {
        let at = Vector3::new(8.0, 70.0, 8.0);
        assert!(request(1136, 0, 1).allowed(64, at));
        assert!(!request(1168, 0, 1).allowed(64, at));
        assert!(!request(1136, 1136, 1).allowed(64, at));
        assert!(request(0, 0, 64).allowed(64, at));
        assert!(!request(0, 0, 128).allowed(64, at));
        assert!(!request(8, 0, 1).allowed(64, at));
        assert!(!request(0, 0, 3).allowed(64, at));
        assert!(!request(0, 0, 0).allowed(64, at));
        assert!(!request(0, 0, -2).allowed(64, at));
        assert!(!request(0, 0, 1).allowed(0, at));
    }

    // Bytes Horizon's `Request::encode` writes for id 300, x -512, z 4096, stride 2, approximate.
    #[test]
    fn decodes_horizon_request_bytes() {
        let bytes = [
            0xAC, 0x02, 0xFF, 0xFF, 0xFE, 0x00, 0x00, 0x00, 0x10, 0x00, 0x02, 0x01,
        ];
        assert_eq!(
            Request::decode(&bytes).ok(),
            Some(Request {
                id: 300,
                x: -512,
                z: 4096,
                stride: 2,
            })
        );
        assert!(Request::decode(&[bytes.as_slice(), &[0]].concat()).is_err());
    }
}
