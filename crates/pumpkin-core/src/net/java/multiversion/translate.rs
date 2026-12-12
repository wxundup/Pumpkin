use std::collections::HashSet;

use pumpkin_data::packet::{CURRENT_MC_VERSION, PacketId, clientbound, serverbound};
use pumpkin_protocol::ConnectionState;

use super::tables as t;
use crate::net::java::multiversion::buf::{Malformed, Res, Tx, lookup};

#[path = "translate/chunk.rs"]
mod chunk;
#[path = "translate/item.rs"]
mod item;
#[path = "translate/play.rs"]
mod play;
#[path = "translate/recipe.rs"]
mod recipe;
#[path = "translate/text.rs"]
mod text;

/// `Ok(None)` when the client gets no packet.
pub fn clientbound(
    state: ConnectionState,
    id: i32,
    payload: &[u8],
    zombies: &mut HashSet<i32>,
) -> Res<Option<(i32, Vec<u8>)>> {
    let ids = match state {
        ConnectionState::HandShake => t::CLIENTBOUND_HANDSHAKE,
        ConnectionState::Status => t::CLIENTBOUND_STATUS,
        ConnectionState::Login | ConnectionState::Transfer => &[],
        ConnectionState::Config => t::CLIENTBOUND_CONFIG,
        ConnectionState::Play => t::CLIENTBOUND_PLAY,
    };
    let mapped = map_packet(ids, id);
    let mut tx = Tx::new(payload);
    let mapped = match state {
        ConnectionState::Config => match PacketId(id) {
            clientbound::config::SELECT_KNOWN_PACKS => {
                offer_packs(&mut tx)?;
                mapped
            }
            clientbound::config::REGISTRY_DATA => {
                registry_data(&mut tx)?.then_some(mapped).flatten()
            }
            clientbound::config::UPDATE_TAGS => {
                tags(&mut tx)?;
                mapped
            }
            clientbound::config::DISCONNECT | clientbound::config::SHOW_DIALOG => {
                text::nbt(&mut tx)?;
                mapped
            }
            clientbound::config::RESOURCE_PACK_PUSH => {
                play::resource_pack(&mut tx)?;
                mapped
            }
            clientbound::config::SERVER_LINKS => {
                play::server_links(&mut tx)?;
                mapped
            }
            clientbound::config::TRANSFER => {
                play::transfer(&mut tx)?;
                mapped
            }
            _ => {
                tx.copy_rest();
                mapped
            }
        },
        ConnectionState::Play => play::clientbound(id, mapped, &mut tx, zombies)?,
        _ => {
            tx.copy_rest();
            mapped
        }
    };
    if !tx.input.is_empty() {
        return Err(Malformed);
    }
    Ok(mapped.map(|id| (id, tx.out)))
}

/// `Ok(None)` when the server gets no packet.
pub fn serverbound(state: ConnectionState, id: i32, payload: &[u8]) -> Res<Option<(i32, Vec<u8>)>> {
    let ids = match state {
        ConnectionState::HandShake => t::SERVERBOUND_HANDSHAKE,
        ConnectionState::Status => t::SERVERBOUND_STATUS,
        ConnectionState::Login | ConnectionState::Transfer => &[],
        ConnectionState::Config => t::SERVERBOUND_CONFIG,
        ConnectionState::Play => t::SERVERBOUND_PLAY,
    };
    let mapped = map_packet(ids, id);
    let mut tx = Tx::new(payload);
    let mapped = match state {
        ConnectionState::Config if mapped == Some(serverbound::config::SELECT_KNOWN_PACKS.0) => {
            selected_packs(&mut tx)?;
            mapped
        }
        ConnectionState::Play => play::serverbound(id, mapped, &mut tx)?,
        _ => {
            tx.copy_rest();
            mapped
        }
    };
    if !tx.input.is_empty() {
        return Err(Malformed);
    }
    Ok(mapped.map(|id| (id, tx.out)))
}

fn map_packet(ids: &[i16], id: i32) -> Option<i32> {
    let mapped = *ids.get(usize::try_from(id).ok()?)?;
    (mapped >= 0).then_some(i32::from(mapped))
}

/// The client only keeps the packs it has itself, and it has `minecraft:core` in its own version.
/// The server's core pack is offered once for each release the client can be. A release
/// knows only the pack of its own name.
fn offer_packs(tx: &mut Tx) -> Res<()> {
    let current = CURRENT_MC_VERSION.to_string();
    let mut packs = Vec::new();
    for _ in 0..tx.read_len()? {
        let pack = (tx.read_string()?, tx.read_string()?, tx.read_string()?);
        if pack.0 == "minecraft" && pack.2 == current {
            packs.extend(t::VERSION_NAMES.iter().map(|name| (pack.0, pack.1, *name)));
        } else {
            packs.push(pack);
        }
    }
    tx.put_var_int(packs.len() as i32);
    for (namespace, id, version) in packs {
        tx.put_string(namespace);
        tx.put_string(id);
        tx.put_string(version);
    }
    Ok(())
}

/// The pack the client chose goes to the server under the server's version.
fn selected_packs(tx: &mut Tx) -> Res<()> {
    let current = CURRENT_MC_VERSION.to_string();
    tx.copy_list(|tx| {
        let namespace = tx.copy_string()?;
        tx.copy_string()?;
        let version = tx.read_string()?;
        let ours = namespace == "minecraft" && t::VERSION_NAMES.contains(&version);
        tx.put_string(if ours { &current } else { version });
        Ok(())
    })
}

fn without_namespace(name: &str) -> Option<&str> {
    name.strip_prefix("minecraft:")
}

/// The 26.2 client takes the entries of its own version from its own data, so they go out
/// without data. An entry it does not have borrows the data of a 26.2 entry, which keeps every
/// id of the registry as the server counts it. `false` for a registry 26.2 does not load.
fn registry_data(tx: &mut Tx) -> Res<bool> {
    let registry = tx.copy_string()?;
    let Some(&(_, known, stand_in)) = t::REGISTRIES.iter().find(|(name, _, _)| *name == registry)
    else {
        tx.input = &[];
        return Ok(false);
    };
    tx.copy_list(|tx| {
        let entry = tx.copy_string()?;
        let has_data = tx.read_bool()?;
        let vanilla = without_namespace(entry);
        if vanilla.is_some_and(|name| known.contains(&name)) {
            tx.put_u8(0);
            if has_data {
                tx.skip_nbt()?;
            }
        } else if vanilla.is_some() && !stand_in.is_empty() {
            tx.put_u8(1);
            tx.put(stand_in);
            if has_data {
                tx.skip_nbt()?;
            }
        } else {
            tx.put_u8(u8::from(has_data));
            if has_data {
                tx.copy_nbt()?;
            }
        }
        Ok(())
    })?;
    Ok(true)
}

/// Tags of registries 26.2 does not have are left out. Entries 26.2 does not have are left
/// out of their tags, a stand-in is not a member of the tags of the thing it stands for.
pub fn tags(tx: &mut Tx) -> Res<()> {
    let registries = tx.read_len()?;
    let mut kept = 0;
    let mut body = Tx::new(tx.input);
    for _ in 0..registries {
        let registry = body.read_string()?;
        let known = t::STATIC_REGISTRIES.contains(&registry)
            || t::REGISTRIES.iter().any(|(name, _, _)| *name == registry);
        let table = t::TAG_IDS
            .iter()
            .find(|(name, _)| *name == registry)
            .map(|(_, table)| *table);
        let start = body.out.len();
        body.put_string(registry);
        body.copy_list(|body| {
            body.copy_string()?;
            let Some(table) = table else {
                return body.copy_list(|body| body.copy_var_int().map(drop));
            };
            let mut ids = Vec::new();
            for _ in 0..body.read_len()? {
                if let Some(mapped) = lookup(table, body.read_var_int()?) {
                    ids.push(mapped);
                    // Before 26.4 each fluid had a flowing one with the id below it.
                    if registry == "minecraft:fluid" && mapped > 0 {
                        ids.push(mapped - 1);
                    }
                }
            }
            body.put_var_int(ids.len() as i32);
            for id in ids {
                body.put_var_int(id);
            }
            Ok(())
        })?;
        if known {
            kept += 1;
        } else {
            body.out.truncate(start);
        }
    }
    tx.input = body.input;
    tx.put_var_int(kept);
    tx.put(&body.out);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(id: PacketId, payload: &[u8]) -> Res<Option<(i32, Vec<u8>)>> {
        clientbound(ConnectionState::Config, id.0, payload, &mut HashSet::new())
    }
    use crate::net::java::multiversion::buf::put_var_int;

    fn string(out: &mut Vec<u8>, value: &str) {
        put_var_int(out, value.len() as i32);
        out.extend_from_slice(value.as_bytes());
    }

    #[test]
    fn known_pack_version_is_the_clients() {
        let mut packet = vec![1];
        for part in ["minecraft", "core", &CURRENT_MC_VERSION.to_string()] {
            string(&mut packet, part);
        }
        let (id, out) = config(clientbound::config::SELECT_KNOWN_PACKS, &packet)
            .unwrap()
            .unwrap();
        assert_eq!(
            Some(id),
            map_packet(
                t::CLIENTBOUND_CONFIG,
                clientbound::config::SELECT_KNOWN_PACKS.0
            )
        );
        assert!(out.ends_with(t::VERSION_NAMES.last().unwrap().as_bytes()));
        let mut chosen = vec![1];
        for part in ["minecraft", "core", t::VERSION_NAMES[0]] {
            string(&mut chosen, part);
        }
        let out = chosen;

        let (_, back) = serverbound(
            ConnectionState::Config,
            serverbound::config::SELECT_KNOWN_PACKS.0,
            &out,
        )
        .unwrap()
        .unwrap();
        assert_eq!(back, packet);
    }

    #[test]
    fn registry_entries_lose_their_data_and_new_ones_borrow_it() {
        let mut packet = Vec::new();
        string(&mut packet, "minecraft:worldgen/biome");
        packet.push(2);
        string(&mut packet, "minecraft:plains");
        packet.extend_from_slice(&[1, 10, 0]);
        string(&mut packet, "minecraft:ice_caves");
        packet.extend_from_slice(&[1, 10, 0]);
        let (_, out) = config(clientbound::config::REGISTRY_DATA, &packet)
            .unwrap()
            .unwrap();

        let mut tx = Tx::new(&out);
        assert_eq!(tx.read_string(), Ok("minecraft:worldgen/biome"));
        assert_eq!(tx.read_var_int(), Ok(2));
        assert_eq!(tx.read_string(), Ok("minecraft:plains"));
        assert_eq!(tx.read_bool(), Ok(false));
        assert_eq!(tx.read_string(), Ok("minecraft:ice_caves"));
        assert_eq!(tx.read_bool(), Ok(true));
        // The borrowed entry is a compound with more in it than the empty one that came in.
        assert_eq!(tx.input.first(), Some(&10));
        assert!(tx.input.len() > 2);
        assert_eq!(tx.skip_nbt(), Ok(()));
        assert!(tx.input.is_empty());
    }

    #[test]
    fn registries_the_client_does_not_load_are_not_sent() {
        let mut packet = Vec::new();
        string(&mut packet, "minecraft:block_sound_set");
        packet.push(0);
        assert_eq!(
            config(clientbound::config::REGISTRY_DATA, &packet),
            Ok(None)
        );
    }

    #[test]
    fn tags_drop_new_registries_and_new_entries() {
        let poplar_planks = (0..2000)
            .find(|&id| {
                lookup(t::BLOCK, id).is_some_and(|m| lookup(t::BLOCK_REVERSE, m) != Some(id))
            })
            .unwrap();
        let mut packet = vec![2];
        string(&mut packet, "minecraft:block");
        packet.push(1);
        string(&mut packet, "minecraft:planks");
        packet.push(2);
        put_var_int(&mut packet, 1);
        put_var_int(&mut packet, poplar_planks);
        string(&mut packet, "minecraft:dispense_behavior_type");
        packet.push(0);
        let mut tx = Tx::new(&packet);
        tags(&mut tx).unwrap();
        assert!(tx.input.is_empty());

        let mut expected = vec![1];
        string(&mut expected, "minecraft:block");
        expected.push(1);
        string(&mut expected, "minecraft:planks");
        expected.extend_from_slice(&[1, 1]);
        assert_eq!(tx.out, expected);
    }

    #[test]
    fn packets_the_client_does_not_have_are_dropped() {
        assert_eq!(config(clientbound::config::COMMANDS, &[]), Ok(None));
    }

    #[test]
    fn truncated_packets_are_malformed() {
        assert_eq!(
            config(clientbound::config::REGISTRY_DATA, &[5, b'a']),
            Err(Malformed)
        );
    }

    #[test]
    fn fluid_tags_get_the_flowing_fluids() {
        // `#water` holds only water, which is 1 in 26.4. Older clients have flowing water as 1.
        let mut packet = vec![1];
        string(&mut packet, "minecraft:fluid");
        packet.push(1);
        string(&mut packet, "minecraft:water");
        let mut expected = packet.clone();
        packet.extend([1, 1]);
        expected.extend([2, 2, 1]);
        let mut tx = Tx::new(&packet);
        tags(&mut tx).unwrap();
        assert_eq!(tx.out, expected);
    }
}
