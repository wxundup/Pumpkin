use std::collections::HashSet;

use pumpkin_data::command_registry::{argument_type as arg, suggestion_type};
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::entity::EntityType;
use pumpkin_data::packet::{PacketId, clientbound as cb, serverbound as sb};

use super::super::tables as t;
use super::item::{exact_components, holds_ids, particle, silent_sound, sound_holder, stack};
use super::{chunk, map_packet, recipe, tags, text};
use crate::net::java::multiversion::buf::{Malformed, Res, Tx, lookup, put_var_int};

/// The metadata index of the item an item display shows.
const ITEM_DISPLAY_ITEM: u8 = 23;

/// The metadata index of the frostbite conversion, which 26.4 added to every zombie. Older
/// clients have the fields of the zombie villager from this index on.
const FROSTBITE_CONVERSION: u8 = 19;

const ZOMBIES: &[&EntityType] = &[
    &EntityType::ZOMBIE,
    &EntityType::HUSK,
    &EntityType::DROWNED,
    &EntityType::FROSTBITE,
    &EntityType::ZOMBIE_VILLAGER,
    &EntityType::ZOMBIFIED_PIGLIN,
];

/// `mapped` is the packet's id for the client. `None` drops the packet.
#[expect(clippy::too_many_lines)]
pub fn clientbound(
    id: i32,
    mapped: Option<i32>,
    tx: &mut Tx,
    zombies: &mut HashSet<i32>,
) -> Res<Option<i32>> {
    use cb::play as p;
    match PacketId(id) {
        p::LOGIN => {
            // Entity id, hardcore flag, dimension names, three limits and three flags.
            tx.copy(5)?;
            tx.copy_list(|tx| tx.copy_string().map(drop))?;
            for _ in 0..3 {
                tx.copy_var_int()?;
            }
            tx.copy(3)?;
            spawn_info(tx)?;
        }
        p::RESPAWN => {
            zombies.clear();
            spawn_info(tx)?;
        }
        p::TRANSFER => transfer(tx)?,
        p::COMMANDS => {
            tx.copy_list(command_node)?;
            tx.copy_var_int()?;
        }
        p::ANIMATE if !t::LAYOUT_26_3 => {
            tx.copy_var_int()?;
            // 26.2 still has the two arm swings in this list: wake up, critical hit, magic hit.
            let action = match tx.read_u8()? {
                0 => 2,
                1 => 4,
                2 => 5,
                _ => return Err(Malformed),
            };
            tx.put_u8(action);
        }
        p::SWING_ANIMATION if !t::LAYOUT_26_3 => {
            tx.copy_var_int()?;
            let off_hand = tx.read_var_int()? == 1;
            // Animation type and duration have no 26.2 counterpart.
            tx.read_var_int()?;
            tx.read_var_int()?;
            tx.put_u8(if off_hand { 3 } else { 0 });
            return Ok(map_packet(t::CLIENTBOUND_PLAY, p::ANIMATE.0));
        }
        p::ENTITY_POSITION_SYNC => {
            tx.copy_var_int()?;
            let (linear, path) = tx.sub(|tx| {
                let linear = match tx.copy_var_int()? {
                    0 => {
                        tx.copy(24)?;
                        true
                    }
                    1 => {
                        tx.copy_list(|tx| {
                            tx.copy(24)?;
                            tx.copy_var_int().map(drop)
                        })?;
                        // Whether the steps start at once.
                        tx.read_bool()?;
                        false
                    }
                    _ => return Err(Malformed),
                };
                Ok(linear)
            })?;
            if t::LAYOUT_26_3 {
                tx.put(&path);
            } else {
                // 26.2 takes only where a path ends. A step is a position and its ticks.
                let mut steps = Tx::new(path.get(1..).ok_or(Malformed)?);
                let mut last = None;
                let count = if linear { 1 } else { steps.read_len()? };
                for _ in 0..count {
                    last = Some(steps.take(24)?);
                    if !linear {
                        steps.read_var_int()?;
                    }
                }
                tx.put(last.ok_or(Malformed)?);
                tx.put(&[0; 24]);
            }
            tx.copy(8)?;
            // The head rotation. `rotate_head` still carries it too.
            tx.take(4)?;
        }
        p::MOVE_ENTITY_POS | p::MOVE_ENTITY_POS_ROT if t::LAYOUT_26_3 => steps(tx)?,
        p::MOVE_ENTITY_POS => {
            let on_ground = entity_delta(tx)?;
            tx.put_u8(on_ground);
        }
        p::MOVE_ENTITY_POS_ROT => {
            let on_ground = entity_delta(tx)?;
            tx.copy(2)?;
            tx.put_u8(on_ground);
        }
        p::MOVE_ENTITY_ROT if !t::LAYOUT_26_3 => {
            tx.copy_var_int()?;
            let on_ground = tx.read_u8()?;
            tx.copy(2)?;
            tx.put_u8(on_ground);
        }
        p::ADD_ENTITY => {
            let entity = tx.copy_var_int()?;
            tx.copy(16)?;
            let kind = tx.read_var_int()?;
            if ZOMBIES.iter().any(|zombie| i32::from(zombie.id) == kind) {
                zombies.insert(entity);
            }
            let Some(client_kind) = lookup(t::ENTITY_TYPE, kind) else {
                tx.input = &[];
                return Ok(None);
            };
            tx.put_var_int(client_kind);
            tx.copy(24)?;
            // A packed velocity: one zero byte, or six bytes and a var int when bit 2 is set.
            let lowest = tx.copy_u8()?;
            if lowest != 0 {
                tx.copy(5)?;
                if lowest & 4 != 0 {
                    tx.copy_var_int()?;
                }
            }
            tx.copy(3)?;
            if kind == i32::from(EntityType::FALLING_BLOCK.id) {
                tx.map_id(t::BLOCK_STATE)?;
            }
        }
        p::SET_ENTITY_DATA => {
            let entity = tx.copy_var_int()?;
            entity_data(tx, zombies.contains(&entity))?;
        }
        p::REMOVE_ENTITIES => tx.copy_list(|tx| {
            zombies.remove(&tx.copy_var_int()?);
            Ok(())
        })?,
        p::UPDATE_MOB_EFFECT | p::REMOVE_MOB_EFFECT => {
            tx.copy_var_int()?;
            tx.map_id(t::MOB_EFFECT)?;
        }
        p::SET_EQUIPMENT => {
            tx.copy_var_int()?;
            while tx.copy_u8()? & 0x80 != 0 {
                stack(tx)?;
            }
            stack(tx)?;
        }
        p::CONTAINER_SET_CONTENT => {
            tx.copy_var_int()?;
            tx.copy_var_int()?;
            tx.copy_list(stack)?;
            stack(tx)?;
        }
        p::CONTAINER_SET_SLOT => {
            tx.copy_var_int()?;
            tx.copy_var_int()?;
            tx.copy(2)?;
            stack(tx)?;
        }
        p::SET_CURSOR_ITEM => stack(tx)?,
        p::SET_PLAYER_INVENTORY => {
            tx.copy_var_int()?;
            stack(tx)?;
        }
        p::MERCHANT_OFFERS => {
            tx.copy_var_int()?;
            tx.copy_list(|tx| {
                trade_cost(tx)?;
                stack(tx)?;
                tx.copy_optional(trade_cost)?;
                // Stock flag, four counters, the price multiplier and the demand.
                tx.copy(25).map(drop)
            })?;
        }
        p::BLOCK_UPDATE => {
            tx.copy(8)?;
            tx.map_id(t::BLOCK_STATE)?;
        }
        p::SECTION_BLOCKS_UPDATE => {
            tx.copy(8)?;
            for _ in 0..tx.copy_len()? {
                let change = tx.read_var_long()?;
                let state = i32::try_from(change >> 12).map_err(|_| Malformed)?;
                let mapped = lookup(t::BLOCK_STATE, state).ok_or(Malformed)?;
                tx.put_var_long((mapped as u64) << 12 | change & 0xfff);
            }
        }
        p::BLOCK_EVENT => {
            tx.copy(10)?;
            tx.map_id(t::BLOCK)?;
        }
        p::LEVEL_EVENT => {
            let event = tx.read_i32()?;
            tx.put(&event.to_be_bytes());
            tx.copy(8)?;
            // Block break and brush completion carry a block state.
            if event == 2001 || event == 3008 {
                let state = tx.read_i32()?;
                let mapped = lookup(t::BLOCK_STATE, state).ok_or(Malformed)?;
                tx.put(&mapped.to_be_bytes());
            }
        }
        p::LEVEL_CHUNK_WITH_LIGHT => chunk::chunk(tx)?,
        p::LIGHT_UPDATE => {
            tx.copy_var_int()?;
            tx.copy_var_int()?;
            chunk::light(tx)?;
        }
        p::LEVEL_PARTICLES if t::LAYOUT_26_3 => particle(tx)?,
        p::LEVEL_PARTICLES => {
            let ((), particle) = tx.sub(particle)?;
            // Two flags, the position and the spread.
            tx.copy(38)?;
            // 26.2 has one speed for all axes.
            tx.copy(4)?;
            tx.take(8)?;
            let count = tx.read_var_int()?;
            tx.put(&count.to_be_bytes());
            // How the client spreads the particles. 26.2 has only the default.
            tx.read_var_int()?;
            tx.put(&particle);
        }
        p::EXPLODE => {
            // Centre, radius and block count.
            tx.copy(32)?;
            // The knockback. 26.4 sends it as a packet of its own.
            tx.put_u8(0);
            if tx.read_bool()? {
                particle(tx)?;
            } else {
                tx.put_var_int(t::PARTICLE_FALLBACK);
            }
            let audible = tx.read_bool()?;
            if audible {
                sound_holder(tx)?;
            } else {
                silent_sound(tx);
            }
            tx.copy_list(|tx| {
                particle(tx)?;
                tx.copy(8)?;
                tx.copy_var_int().map(drop)
            })?;
            if t::LAYOUT_26_3 {
                tx.put_u8(u8::from(audible));
            }
        }
        p::SOUND | p::SOUND_ENTITY => sound_holder(tx)?,
        p::AWARD_STATS => tx.filter_list(|tx| {
            let table = match tx.copy_var_int()? {
                0 => t::BLOCK,
                1..=5 => t::ITEM,
                6 | 7 => t::ENTITY_TYPE,
                8 => t::CUSTOM_STAT,
                _ => return Err(Malformed),
            };
            let known = tx.map_var_int(table)?.is_some();
            tx.copy_var_int()?;
            Ok(known)
        })?,
        p::MAP_ITEM_DATA => {
            tx.copy_var_int()?;
            tx.copy(2)?;
            tx.copy_optional(|tx| {
                tx.copy_list(|tx| {
                    tx.map_id(t::MAP_DECORATION)?;
                    tx.copy(3)?;
                    tx.copy_optional(text::nbt)
                })
            })?;
        }
        p::PLAYER_CHAT => player_chat(tx)?,
        // Packets that start with text, or hold only text.
        p::SYSTEM_CHAT
        | p::DISGUISED_CHAT
        | p::DISCONNECT
        | p::SET_ACTION_BAR_TEXT
        | p::SET_TITLE_TEXT
        | p::SET_SUBTITLE_TEXT
        | p::SERVER_DATA => text::nbt(tx)?,
        p::TAB_LIST => {
            text::nbt(tx)?;
            text::nbt(tx)?;
        }
        p::PLAYER_COMBAT_KILL => {
            tx.copy_var_int()?;
            text::nbt(tx)?;
        }
        p::OPEN_SCREEN => {
            tx.copy_var_int()?;
            tx.map_id(t::MENU)?;
            text::nbt(tx)?;
        }
        p::BOSS_EVENT => {
            tx.copy(16)?;
            // Adding a bar and changing its title carry the title.
            if matches!(tx.copy_var_int()?, 0 | 3) {
                text::nbt(tx)?;
            }
        }
        p::UPDATE_ATTRIBUTES => {
            tx.copy_var_int()?;
            tx.filter_list(|tx| {
                let known = tx.map_var_int(t::ATTRIBUTE)?.is_some();
                tx.copy(8)?;
                tx.copy_list(|tx| {
                    tx.copy_string()?;
                    tx.copy(9).map(drop)
                })?;
                Ok(known)
            })?;
        }
        p::SET_OBJECTIVE => {
            tx.copy_string()?;
            // Create and update carry the title, the render type and a number format.
            if matches!(tx.copy_u8()?, 0 | 2) {
                text::nbt(tx)?;
                tx.copy_var_int()?;
                tx.copy_optional(number_format)?;
            }
        }
        p::SET_SCORE => {
            tx.copy_string()?;
            tx.copy_string()?;
            tx.copy_var_int()?;
            tx.copy_optional(text::nbt)?;
            tx.copy_optional(number_format)?;
        }
        p::SET_PLAYER_TEAM => {
            tx.copy_string()?;
            if matches!(tx.copy_u8()?, 0 | 2) {
                let mut component = || {
                    let mut part = Tx::new(tx.input);
                    text::nbt(&mut part)?;
                    tx.input = part.input;
                    Ok::<_, Malformed>(part.out)
                };
                let display = component()?;
                let prefix = component()?;
                let suffix = component()?;
                let visibility = tx.read_var_int()?;
                let collision = tx.read_var_int()?;
                let color = if tx.read_bool()? {
                    tx.read_var_int()?
                } else {
                    -1
                };
                let options = tx.read_u8()?;
                tx.put(&display);
                if t::VERSION_NAMES.contains(&"26.1") {
                    tx.put_u8(options);
                    tx.put_var_int(visibility);
                    tx.put_var_int(collision);
                    tx.put_var_int(if color < 0 { 21 } else { color });
                    tx.put(&prefix);
                    tx.put(&suffix);
                } else {
                    tx.put(&prefix);
                    tx.put(&suffix);
                    tx.put_var_int(visibility);
                    tx.put_var_int(collision);
                    tx.put_u8(u8::from(color >= 0));
                    if color >= 0 {
                        tx.put_var_int(color);
                    }
                    tx.put_u8(options);
                }
            }
        }
        p::PLAYER_INFO_UPDATE => player_info(tx)?,
        p::SHOW_DIALOG => {
            // A dialog by registry id plus one, or zero and the dialog itself.
            if tx.copy_var_int()? == 0 {
                text::nbt(tx)?;
            }
        }
        p::RESOURCE_PACK_PUSH => resource_pack(tx)?,
        p::SERVER_LINKS => server_links(tx)?,
        p::BLOCK_ENTITY_DATA => {
            tx.copy(8)?;
            if tx.map_var_int(t::BLOCK_ENTITY_TYPE)?.is_none() {
                tx.input = &[];
                return Ok(None);
            }
            text::nbt(tx)?;
        }
        p::UPDATE_TAGS => tags(tx)?,
        p::UPDATE_RECIPES => recipe::update_recipes(tx)?,
        p::RECIPE_BOOK_ADD => recipe::recipe_book_add(tx)?,
        p::PLACE_GHOST_RECIPE => {
            tx.copy_var_int()?;
            recipe::recipe_display(tx)?;
        }
        p::UPDATE_ADVANCEMENTS => recipe::advancements(tx)?,
        _ => {}
    }
    tx.copy_rest();
    Ok(mapped)
}

/// `id` is the packet's id for the client and `mapped` for the server.
pub fn serverbound(id: i32, mapped: Option<i32>, tx: &mut Tx) -> Res<Option<i32>> {
    use sb::play as p;
    if t::SWING == Some(id) {
        // The server takes no hand here. An off-hand swing reaches the server as a main-hand one.
        tx.read_var_int()?;
        return Ok(Some(p::PUNCH.0));
    }
    let Some(mapped) = mapped else {
        tx.input = &[];
        return Ok(None);
    };
    match PacketId(mapped) {
        p::ACCEPT_TELEPORTATION if !t::LAYOUT_26_3 => {
            tx.copy_var_int()?;
            // 26.3 added the position and rotation the client ended at.
            tx.put(&[0; 32]);
        }
        p::PLAYER_ACTION => {
            // 26.4 put `cancel_use_item` before the hand swap and the stab.
            let action = tx.read_var_int()?;
            tx.put_var_int(if action < 6 { action } else { action + 1 });
        }
        p::SIGN_UPDATE if !t::LAYOUT_26_3 => {
            tx.copy(8)?;
            let slot = tx.take(1)?;
            for _ in 0..4 {
                tx.copy_string()?;
            }
            tx.put(slot);
        }
        p::SET_CREATIVE_MODE_SLOT => {
            tx.copy(2)?;
            if tx.copy_var_int()? > 0 {
                tx.map_id(t::ITEM_REVERSE)?;
                let added = tx.read_len()?;
                let removed = tx.read_len()?;
                let mut kept = 0;
                let mut body = Vec::new();
                for _ in 0..added {
                    let kind = lookup(t::DATA_COMPONENT_REVERSE, tx.read_var_int()?);
                    let len = tx.read_len()?;
                    let value = tx.take(len)?;
                    // Ids inside a value are the client's. Such a component is left out.
                    if let Some(kind) = kind
                        && !component_holds_ids(kind)
                    {
                        kept += 1;
                        put_var_int(&mut body, kind);
                        put_var_int(&mut body, len as i32);
                        body.extend_from_slice(value);
                    }
                }
                let mut gone = Vec::new();
                for _ in 0..removed {
                    if let Some(kind) = lookup(t::DATA_COMPONENT_REVERSE, tx.read_var_int()?) {
                        gone.push(kind);
                    }
                }
                tx.put_var_int(kept);
                tx.put_var_int(gone.len() as i32);
                tx.put(&body);
                for kind in gone {
                    tx.put_var_int(kind);
                }
            }
        }
        p::CONTAINER_CLICK => {
            tx.copy_var_int()?;
            tx.copy_var_int()?;
            tx.copy(3)?;
            tx.copy_var_int()?;
            tx.copy_list(|tx| {
                tx.copy(2)?;
                hashed_stack(tx)
            })?;
            hashed_stack(tx)?;
        }
        _ => {}
    }
    tx.copy_rest();
    Ok(Some(mapped))
}

fn component_holds_ids(kind: i32) -> bool {
    u8::try_from(kind)
        .ok()
        .and_then(DataComponent::try_from_id)
        .is_none_or(holds_ids)
}

/// An item the client describes by hashes of its components.
fn hashed_stack(tx: &mut Tx) -> Res<()> {
    tx.copy_optional(|tx| {
        tx.map_id(t::ITEM_REVERSE)?;
        tx.copy_var_int()?;
        tx.filter_list(|tx| {
            let known = tx.map_var_int(t::DATA_COMPONENT_REVERSE)?.is_some();
            tx.copy(4)?;
            Ok(known)
        })?;
        tx.filter_list(|tx| Ok(tx.map_var_int(t::DATA_COMPONENT_REVERSE)?.is_some()))
    })
}

/// The start of the spawn info in `login` and `respawn`, up to the game modes. They are var ints
/// with an optional previous mode, and before 26.3 bytes with -1 for none. 26.4 took out the seed
/// before them and the debug flag after them.
fn spawn_info(tx: &mut Tx) -> Res<()> {
    tx.copy_var_int()?;
    tx.copy_string()?;
    tx.put(&[0; 8]);
    if t::LAYOUT_26_3 {
        tx.copy_var_int()?;
        tx.copy_var_int()?;
    } else {
        let mode = tx.read_var_int()?;
        let previous = tx.read_var_int()? - 1;
        tx.put_u8(mode as u8);
        tx.put_u8(previous as u8);
    }
    tx.put_u8(0);
    Ok(())
}

fn command_node(tx: &mut Tx) -> Res<()> {
    let flags = tx.copy_u8()?;
    tx.copy_list(|tx| tx.copy_var_int().map(drop))?;
    if flags & 8 != 0 {
        tx.copy_var_int()?;
    }
    match flags & 3 {
        1 => {
            tx.copy_string()?;
        }
        2 => {
            tx.copy_string()?;
            let parser = tx.read_var_int()?;
            let ((), properties) = tx.sub(|tx| parser_properties(parser, tx))?;
            if let Some(mapped) = lookup(t::COMMAND_ARGUMENT, parser) {
                tx.put_var_int(mapped);
                tx.put(&properties);
            } else {
                // The string parsers are one parser with a kind in the client. A parser the
                // client lacks becomes a greedy string, which takes any input, and the server
                // still parses what it sends.
                tx.put_var_int(STRING_PARSER);
                tx.put_var_int(match parser {
                    arg::WORD => 0,
                    arg::QUOTED_STRING => 1,
                    _ => 2,
                });
            }
            if flags & 0x10 != 0 {
                suggestions(tx)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// The id of `brigadier:string`, which every translated version shares.
const STRING_PARSER: i32 = 5;

/// Suggestions by registry id. The client takes a name. 26.4 also sends fixed lists, which an
/// older client asks the server for.
fn suggestions(tx: &mut Tx) -> Res<()> {
    let name = match tx.read_var_int()? {
        suggestion_type::AVAILABLE_SOUNDS => "minecraft:available_sounds",
        suggestion_type::SUMMONABLE_ENTITIES => "minecraft:summonable_entities",
        suggestion_type::LITERAL => {
            for _ in 0..tx.read_len()? {
                tx.read_string()?;
            }
            "minecraft:ask_server"
        }
        _ => "minecraft:ask_server",
    };
    tx.put_string(name);
    Ok(())
}

/// The properties of an argument parser, by its id for the server. Those the client's parser
/// does not have are read and left out.
fn parser_properties(parser: i32, tx: &mut Tx) -> Res<()> {
    let bounds = |tx: &mut Tx, size: usize| -> Res<()> {
        let flags = tx.copy_u8()?;
        if flags & 1 != 0 {
            tx.copy(size)?;
        }
        if flags & 2 != 0 {
            tx.copy(size)?;
        }
        Ok(())
    };
    match parser {
        arg::FLOAT | arg::INTEGER => bounds(tx, 4)?,
        arg::DOUBLE | arg::LONG => bounds(tx, 8)?,
        arg::ENTITY | arg::SCORE_HOLDER => {
            tx.copy(1)?;
        }
        arg::RESOURCE | arg::RESOURCE_OR_TAG | arg::RESOURCE_SELECTOR => {
            tx.copy_string()?;
        }
        arg::TIME => {
            // Older clients have only a minimum, and always.
            let flags = tx.read_u8()?;
            let min = if flags & 1 != 0 {
                tx.read_i32()?
            } else {
                i32::MIN
            };
            if flags & 2 != 0 {
                tx.read_i32()?;
            }
            tx.put(&min.to_be_bytes());
        }
        arg::VEC2 | arg::VEC3 => {
            tx.read_bool()?;
        }
        arg::PATTERN => {
            tx.read_string()?;
            if tx.read_bool()? {
                tx.skip_nbt()?;
            }
        }
        // The loot context the value is checked in.
        arg::LOOT_MODIFIER
        | arg::LOOT_PREDICATE
        | arg::LOOT_TABLE
        | arg::CONTEXT_FLOAT_PROVIDER
        | arg::CONTEXT_INT_PROVIDER
        | arg::SLOT_SOURCE => {
            tx.read_var_int()?;
        }
        _ => {}
    }
    Ok(())
}

/// Entity id, flags with the step count, and since 26.4 whether the steps start at once.
fn steps(tx: &mut Tx) -> Res<()> {
    tx.copy_var_int()?;
    if tx.copy_var_int()? >> 1 > 0 {
        tx.read_bool()?;
    }
    Ok(())
}

/// Entity id, flags with the step count, and the steps. 26.2 takes one move, their sum.
/// Returns the on-ground flag.
fn entity_delta(tx: &mut Tx) -> Res<u8> {
    tx.copy_var_int()?;
    let properties = tx.read_var_int()?;
    let steps = usize::try_from(properties >> 1).map_err(|_| Malformed)?;
    if steps > 0 {
        tx.read_bool()?;
    }
    let mut sum = [0i16; 3];
    for _ in 0..steps.max(1) {
        if steps > 0 {
            tx.read_var_int()?;
        }
        for axis in &mut sum {
            let bytes = tx.take(2)?;
            let delta = bytes
                .iter()
                .fold(0u16, |value, byte| value << 8 | u16::from(*byte));
            *axis = axis.wrapping_add(delta as i16);
        }
    }
    for axis in sum {
        tx.put(&axis.to_be_bytes());
    }
    Ok((properties & 1) as u8)
}

fn trade_cost(tx: &mut Tx) -> Res<()> {
    tx.map_id(t::ITEM)?;
    tx.copy_var_int()?;
    exact_components(tx)
}

/// The entries of an entity's metadata up to the end marker.
fn entity_data(tx: &mut Tx, zombie: bool) -> Res<()> {
    loop {
        let mut index = tx.read_u8()?;
        if index == 0xff {
            tx.put_u8(index);
            return Ok(());
        }
        let kind = tx.read_var_int()?;
        // A dye colour. Only the cushion has one, and the client sees a cushion as an item
        // display, so the colour becomes the item it shows: a carpet.
        if kind == 43 && !t::LAYOUT_26_3 {
            let colour = usize::try_from(tx.read_var_int()?).map_err(|_| Malformed)?;
            let carpet = *t::CARPETS.get(colour).ok_or(Malformed)?;
            tx.put(&[ITEM_DISPLAY_ITEM, 7, 1]);
            tx.put_var_int(carpet);
            tx.put(&[0, 0]);
            continue;
        }
        let (keep, value) = tx.sub(|tx| entity_data_value(kind, tx))?;
        if zombie && index >= FROSTBITE_CONVERSION {
            if index == FROSTBITE_CONVERSION {
                continue;
            }
            index -= 1;
        }
        if keep {
            tx.put_u8(index);
            tx.put_var_int(kind);
            tx.put(&value);
        }
    }
}

/// One metadata value by its serializer id. Clients before 26.3 have ids up to 42. `false` leaves it out.
fn entity_data_value(kind: i32, tx: &mut Tx) -> Res<bool> {
    match kind {
        // byte, boolean
        0 | 8 => {
            tx.copy(1)?;
        }
        // Var ints: int, direction, optional unsigned int, pose, the variants and states, arm.
        1 | 12 | 19..=32 | 35..=38 | 42 | 43 => {
            tx.copy_var_int()?;
        }
        2 => tx.copy_var_long()?,
        3 => {
            tx.copy(4)?;
        }
        4 => {
            tx.copy_string()?;
        }
        5 => text::nbt(tx)?,
        6 => tx.copy_optional(text::nbt)?,
        7 => stack(tx)?,
        // rotations, vector
        9 | 39 => {
            tx.copy(12)?;
        }
        10 => {
            tx.copy(8)?;
        }
        11 => tx.copy_optional(|tx| tx.copy(8).map(drop))?,
        13 => tx.copy_optional(|tx| tx.copy(16).map(drop))?,
        // 15 is an optional block state. Zero is none and also air, so it maps to itself.
        14 | 15 => {
            tx.map_id(t::BLOCK_STATE)?;
        }
        16 => particle(tx)?,
        17 => tx.copy_list(particle)?,
        18 => {
            for _ in 0..3 {
                tx.copy_var_int()?;
            }
        }
        33 => tx.copy_optional(|tx| {
            tx.copy_string()?;
            tx.copy(8).map(drop)
        })?,
        // A painting variant by registry id. One sent inline is not supported.
        34 => {
            if tx.copy_var_int()? == 0 {
                return Err(Malformed);
            }
        }
        40 => {
            tx.copy(16)?;
        }
        41 => profile(tx)?,
        _ => return Err(Malformed),
    }
    Ok(true)
}

/// A player profile, complete or partial, and its skin overrides.
fn profile(tx: &mut Tx) -> Res<()> {
    let string = |tx: &mut Tx| tx.copy_string().map(drop);
    if tx.copy_bool()? {
        tx.copy(16)?;
        tx.copy_string()?;
    } else {
        tx.copy_optional(string)?;
        tx.copy_optional(|tx| tx.copy(16).map(drop))?;
    }
    tx.copy_list(|tx| {
        tx.copy_string()?;
        tx.copy_string()?;
        tx.copy_optional(string)
    })?;
    for _ in 0..3 {
        tx.copy_optional(string)?;
    }
    tx.copy_optional(|tx| tx.copy(1).map(drop))
}

/// How a score is shown: blank, with a style, or as a fixed text.
fn number_format(tx: &mut Tx) -> Res<()> {
    if tx.copy_var_int()? != 0 {
        text::nbt(tx)?;
    }
    Ok(())
}

/// The actions as a bit set, then for each player the fields of the actions that are set.
fn player_info(tx: &mut Tx) -> Res<()> {
    let actions = tx.copy_u8()?;
    tx.copy_list(|tx| {
        tx.copy(16)?;
        // add_player: name and profile properties
        if actions & 1 != 0 {
            tx.copy_string()?;
            tx.copy_list(|tx| {
                tx.copy_string()?;
                tx.copy_string()?;
                tx.copy_optional(|tx| tx.copy_string().map(drop))
            })?;
        }
        // initialize_chat: session id, key expiry, key and its signature
        if actions & 2 != 0 {
            tx.copy_optional(|tx| {
                tx.copy(24)?;
                tx.copy_byte_array()?;
                tx.copy_byte_array().map(drop)
            })?;
        }
        // update_game_mode, update_listed, update_latency
        if actions & 4 != 0 {
            tx.copy_var_int()?;
        }
        if actions & 8 != 0 {
            tx.copy(1)?;
        }
        if actions & 0x10 != 0 {
            tx.copy_var_int()?;
        }
        // update_display_name
        if actions & 0x20 != 0 {
            tx.copy_optional(text::nbt)?;
        }
        // update_list_order, update_hat
        if actions & 0x40 != 0 {
            tx.copy_var_int()?;
        }
        if actions & 0x80 != 0 {
            tx.copy(1)?;
        }
        Ok(())
    })
}

/// Id, address, hash, the required flag and an optional prompt.
pub fn resource_pack(tx: &mut Tx) -> Res<()> {
    tx.copy(16)?;
    tx.copy_string()?;
    tx.copy_string()?;
    tx.copy(1)?;
    tx.copy_optional(text::nbt)
}

/// Host, port and the properties that only 26.4 takes.
pub fn transfer(tx: &mut Tx) -> Res<()> {
    tx.copy_string()?;
    tx.copy_var_int()?;
    tx.input = &[];
    Ok(())
}

/// Links with a known label by id or a label of their own.
pub fn server_links(tx: &mut Tx) -> Res<()> {
    tx.copy_list(|tx| {
        if tx.copy_bool()? {
            tx.copy_var_int()?;
        } else {
            text::nbt(tx)?;
        }
        tx.copy_string().map(drop)
    })
}

/// Finds the filter mask of a chat message, the one part of it that older clients read another way.
fn player_chat(tx: &mut Tx) -> Res<()> {
    let signature = |tx: &mut Tx| tx.copy(256).map(drop);
    tx.copy_var_int()?;
    tx.copy(16)?;
    tx.copy_var_int()?;
    tx.copy_optional(signature)?;
    tx.copy_string()?;
    tx.copy(16)?;
    // Earlier messages by cache index plus one, or zero and a full signature.
    tx.copy_list(|tx| {
        if tx.copy_var_int()? == 0 {
            signature(tx)?;
        }
        Ok(())
    })?;
    tx.copy_optional(text::nbt)?;
    if tx.copy_var_int()? == 2 {
        chunk::bit_set(tx)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(packet: PacketId, input: &[u8]) -> Res<Option<(i32, Vec<u8>)>> {
        let mut tx = Tx::new(input);
        let mapped = map_packet(t::CLIENTBOUND_PLAY, packet.0);
        let id = clientbound(packet.0, mapped, &mut tx, &mut HashSet::new())?;
        Ok(id.map(|id| (id, tx.out)))
    }

    fn server(id: i32, input: &[u8]) -> Res<Option<(i32, Vec<u8>)>> {
        let mut tx = Tx::new(input);
        let mapped = map_packet(t::SERVERBOUND_PLAY, id);
        let id = serverbound(id, mapped, &mut tx)?;
        Ok(id.map(|id| (id, tx.out)))
    }

    fn body(packet: PacketId, input: &[u8]) -> Vec<u8> {
        client(packet, input)
            .ok()
            .flatten()
            .map(|(_, out)| out)
            .unwrap_or_default()
    }

    #[test]
    fn animate_actions_move_past_the_swings() {
        if t::LAYOUT_26_3 {
            return;
        }
        assert_eq!(body(cb::play::ANIMATE, &[9, 0]), vec![9, 2]);
        assert_eq!(body(cb::play::ANIMATE, &[9, 2]), vec![9, 5]);
        assert_eq!(client(cb::play::ANIMATE, &[9, 3]), Err(Malformed));
    }

    #[test]
    fn swing_animation_becomes_animate() {
        if t::LAYOUT_26_3 {
            return;
        }
        let animate = map_packet(t::CLIENTBOUND_PLAY, cb::play::ANIMATE.0);
        assert_eq!(
            client(cb::play::SWING_ANIMATION, &[9, 1, 0, 6]),
            Ok(animate.map(|id| (id, vec![9, 3])))
        );
        assert_eq!(
            client(cb::play::SWING_ANIMATION, &[9, 0, 0, 6]),
            Ok(animate.map(|id| (id, vec![9, 0])))
        );
    }

    #[test]
    fn move_steps_are_summed() {
        // Entity 5, on ground, two steps of (1, -1, 2) and (2, 0, -3) that start at once.
        let input = [
            5, 0b101, 1, 1, 0, 1, 0xff, 0xff, 0, 2, 1, 0, 2, 0, 0, 0xff, 0xfd,
        ];
        let expected = if t::LAYOUT_26_3 {
            vec![
                5, 0b101, 1, 0, 1, 0xff, 0xff, 0, 2, 1, 0, 2, 0, 0, 0xff, 0xfd,
            ]
        } else {
            vec![5, 0, 3, 0xff, 0xff, 0xff, 0xff, 1]
        };
        assert_eq!(body(cb::play::MOVE_ENTITY_POS, &input), expected);
        // No steps: one delta, not on ground, then the rotation.
        let input = [5, 0, 0, 1, 0, 2, 0, 3, 40, 50];
        let expected = if t::LAYOUT_26_3 {
            input.to_vec()
        } else {
            vec![5, 0, 1, 0, 2, 0, 3, 40, 50, 0]
        };
        assert_eq!(body(cb::play::MOVE_ENTITY_POS_ROT, &input), expected);
    }

    #[test]
    fn position_sync_loses_the_head_rotation() {
        // Two steps, which start at once, two rotations, the head rotation, on ground.
        let mut input = vec![5, 1, 2];
        input.extend([1; 24]);
        input.push(1);
        input.extend([2; 24]);
        input.extend([2, 1]);
        input.extend([7; 8]);
        input.extend([9; 4]);
        input.push(1);
        let mut expected = vec![5];
        if t::LAYOUT_26_3 {
            expected.extend([1, 2]);
            expected.extend([1; 24]);
            expected.push(1);
            expected.extend([2; 24]);
            expected.push(2);
        } else {
            expected.extend([2; 24]);
            expected.extend([0; 24]);
        }
        expected.extend([7; 8]);
        expected.push(1);
        assert_eq!(body(cb::play::ENTITY_POSITION_SYNC, &input), expected);
    }

    #[test]
    fn spawn_info_gets_a_seed_and_a_debug_flag() {
        // Dimension type 0, name "a", survival, no previous mode, then the rest.
        let input = [0, 1, b'a', 0, 0, 9, 9];
        let mut expected = vec![0, 1, b'a'];
        expected.extend([0; 8]);
        expected.extend([0, if t::LAYOUT_26_3 { 0 } else { 0xff }, 0, 9, 9]);
        assert_eq!(body(cb::play::RESPAWN, &input), expected);
    }

    #[test]
    fn explosions_without_a_particle_or_sound_get_stand_ins() {
        let mut input = vec![1; 32];
        input.extend([0, 0, 0]);
        let mut expected = vec![1; 32];
        expected.push(0);
        put_var_int(&mut expected, t::PARTICLE_FALLBACK);
        put_var_int(&mut expected, t::SILENT_SOUND + 1);
        expected.push(0);
        if t::LAYOUT_26_3 {
            expected.push(0);
        }
        assert_eq!(body(cb::play::EXPLODE, &input), expected);
    }

    #[test]
    fn command_parsers_get_the_ids_and_properties_of_the_client() {
        let argument = |parser: i32, properties: &[u8]| {
            let mut out = vec![1, 2, 0, 1, b'a', parser as u8];
            out.extend(properties);
            out.push(0);
            out
        };
        for (parser, properties, client, client_properties) in [
            (arg::SWING_ANIMATION, &[][..], STRING_PARSER, &[2][..]),
            (arg::WORD, &[], STRING_PARSER, &[0]),
            (arg::INTEGER, &[1, 0, 0, 0, 7], 3, &[1, 0, 0, 0, 7]),
            (arg::TIME, &[3, 0, 0, 0, 7, 0, 0, 0, 9], 43, &[0, 0, 0, 7]),
            (arg::VEC3, &[1], 10, &[]),
        ] {
            if parser == arg::SWING_ANIMATION && t::LAYOUT_26_3 {
                continue;
            }
            assert_eq!(
                body(cb::play::COMMANDS, &argument(parser, properties)),
                argument(client, client_properties)
            );
        }
    }

    #[test]
    fn suggestions_go_by_name() {
        let word = arg::WORD as u8;
        let input = [
            1,
            0x12,
            0,
            1,
            b'a',
            word,
            suggestion_type::LITERAL as u8,
            1,
            1,
            b'x',
            0,
        ];
        let mut expected = vec![1, 0x12, 0, 1, b'a', STRING_PARSER as u8, 0, 20];
        expected.extend(b"minecraft:ask_server");
        expected.push(0);
        assert_eq!(body(cb::play::COMMANDS, &input), expected);
    }

    #[test]
    fn zombie_metadata_skips_the_frostbite_conversion() {
        let mut zombies = HashSet::new();
        let mut send = |packet: PacketId, input: &[u8]| {
            let mut tx = Tx::new(input);
            clientbound(packet.0, Some(0), &mut tx, &mut zombies).map(|_| tx.out)
        };
        let mut spawn = vec![7];
        spawn.extend([0; 16]);
        put_var_int(&mut spawn, i32::from(EntityType::ZOMBIE_VILLAGER.id));
        spawn.extend([0; 24]);
        spawn.extend([0; 5]);
        assert!(send(cb::play::ADD_ENTITY, &spawn).is_ok());
        // The frostbite conversion at 19 and the villager conversion at 20.
        let data = [19, 8, 1, 20, 8, 1, 0xff];
        let packet = |entity: u8| [&[entity], &data[..]].concat();
        assert_eq!(
            send(cb::play::SET_ENTITY_DATA, &packet(7)),
            Ok(vec![7, 19, 8, 1, 0xff])
        );
        assert_eq!(send(cb::play::SET_ENTITY_DATA, &packet(8)), Ok(packet(8)));
        assert_eq!(send(cb::play::REMOVE_ENTITIES, &[1, 7]), Ok(vec![1, 7]));
        assert_eq!(send(cb::play::SET_ENTITY_DATA, &packet(7)), Ok(packet(7)));
    }

    #[test]
    fn hand_swap_moves_past_the_cancelled_item_use() {
        let action = t::SERVERBOUND_PLAY
            .iter()
            .position(|&mapped| i32::from(mapped) == sb::play::PLAYER_ACTION.0)
            .and_then(|id| i32::try_from(id).ok())
            .unwrap_or(-1);
        let mapped = |input| server(action, input).ok().flatten().map(|(_, out)| out);
        assert_eq!(mapped(&[5, 9]), Some(vec![5, 9]));
        assert_eq!(mapped(&[6, 9]), Some(vec![7, 9]));
    }

    #[test]
    fn cushion_colour_becomes_the_carpet_of_an_item_display() {
        if t::LAYOUT_26_3 {
            return;
        }
        // Index 0 byte 1, index 8 dye colour 14 (red), end.
        let input = [4, 0, 0, 1, 8, 43, 14, 0xff];
        let mut expected = vec![4, 0, 0, 1, ITEM_DISPLAY_ITEM, 7, 1];
        put_var_int(&mut expected, t::CARPETS.get(14).copied().unwrap_or(0));
        expected.extend([0, 0, 0xff]);
        assert_eq!(body(cb::play::SET_ENTITY_DATA, &input), expected);
        assert_eq!(
            client(cb::play::SET_ENTITY_DATA, &[4, 8, 43, 16, 0xff]),
            Err(Malformed)
        );
    }

    #[test]
    fn cushion_spawns_as_an_item_display() {
        if t::LAYOUT_26_3 {
            return;
        }
        let cushion = i32::from(EntityType::CUSHION.id);
        let display = i32::from(EntityType::ITEM_DISPLAY.id);
        assert_eq!(
            lookup(t::ENTITY_TYPE, cushion),
            lookup(t::ENTITY_TYPE, display)
        );
        assert!(lookup(t::ENTITY_TYPE, cushion).is_some());
    }

    #[test]
    fn team_and_objective_text_is_rewritten() {
        // {hover_event:{action:"show_entity",id:<id>}}
        let text = |id: &str| {
            let mut out = vec![10, 10, 0, 11];
            out.extend(b"hover_event");
            out.extend([8, 0, 6]);
            out.extend(b"action");
            out.extend([0, 11]);
            out.extend(b"show_entity");
            out.extend([8, 0, 2, b'i', b'd', 0, id.len() as u8]);
            out.extend(id.as_bytes());
            out.extend([0, 0]);
            out
        };
        let (hover, shown) = (text("frostbite"), text("minecraft:zombie"));
        // Objective "o", create, title, render type 0, no number format.
        let mut input = vec![1, b'o', 0];
        input.extend(&hover);
        input.extend([0, 0]);
        let mut expected = vec![1, b'o', 0];
        expected.extend(&shown);
        expected.extend([0, 0]);
        assert_eq!(body(cb::play::SET_OBJECTIVE, &input), expected);
        // Removing an objective has no text.
        assert_eq!(
            body(cb::play::SET_OBJECTIVE, &[1, b'o', 1]),
            vec![1, b'o', 1]
        );
        // Player info with only a display name for one player.
        let mut input = vec![0x20, 1];
        input.extend([7; 16]);
        input.push(1);
        input.extend(&hover);
        let mut expected = vec![0x20, 1];
        expected.extend([7; 16]);
        expected.push(1);
        expected.extend(&shown);
        assert_eq!(body(cb::play::PLAYER_INFO_UPDATE, &input), expected);
    }

    #[test]
    fn section_update_maps_the_state() {
        let highest = (1 << t::STATE_BITS.0) - 1;
        let state = (0..highest)
            .rev()
            .find(|state| lookup(t::BLOCK_STATE, *state).is_some_and(|mapped| mapped != *state))
            .unwrap_or(0);
        let mut input = Tx::new(&[]);
        input.put(&[0; 8]);
        input.put_var_int(1);
        input.put_var_long((state as u64) << 12 | 0x123);
        let mut expected = Tx::new(&[]);
        expected.put(&[0; 8]);
        expected.put_var_int(1);
        let mapped = lookup(t::BLOCK_STATE, state).unwrap_or(0);
        expected.put_var_long((mapped as u64) << 12 | 0x123);
        assert_ne!(state, 0);
        assert_eq!(
            body(cb::play::SECTION_BLOCKS_UPDATE, &input.out),
            expected.out
        );
    }

    #[test]
    fn particles_packet_is_reordered() {
        if t::LAYOUT_26_3 {
            return;
        }
        // Particle 0 without options, flags, position and spread, three speeds, count 3, type 1.
        let mut input = vec![0, 1, 0];
        input.extend([4; 36]);
        input.extend([5; 4]);
        input.extend([6; 8]);
        input.extend([3, 1]);
        let mut expected = vec![1, 0];
        expected.extend([4; 36]);
        expected.extend([5; 4]);
        expected.extend([0, 0, 0, 3, 0]);
        assert_eq!(body(cb::play::LEVEL_PARTICLES, &input), expected);
    }

    #[test]
    fn swing_becomes_punch() {
        if let Some(swing) = t::SWING {
            assert_eq!(
                server(swing, &[1]),
                Ok(Some((sb::play::PUNCH.0, Vec::new())))
            );
        }
    }

    #[test]
    fn teleport_confirmation_is_padded() {
        if t::LAYOUT_26_3 {
            return;
        }
        let mut expected = vec![7];
        expected.extend([0; 32]);
        assert_eq!(
            server(0, &[7]),
            Ok(Some((sb::play::ACCEPT_TELEPORTATION.0, expected)))
        );
    }

    #[test]
    fn creative_slot_drops_components_that_hold_ids() {
        let container = lookup(
            t::DATA_COMPONENT,
            i32::from(DataComponent::Container.to_id()),
        )
        .unwrap_or(0);
        let damage = i32::from(DataComponent::Damage.to_id());
        let creative = t::SERVERBOUND_PLAY
            .iter()
            .position(|&mapped| i32::from(mapped) == sb::play::SET_CREATIVE_MODE_SLOT.0)
            .and_then(|id| i32::try_from(id).ok())
            .unwrap_or(0);
        // Slot 36, one stone, two added components: an empty container and damage 7.
        let input = [0, 36, 1, 1, 2, 0, container as u8, 1, 0, damage as u8, 1, 7];
        assert_eq!(
            server(creative, &input),
            Ok(Some((
                sb::play::SET_CREATIVE_MODE_SLOT.0,
                vec![0, 36, 1, 1, 1, 0, damage as u8, 1, 7]
            )))
        );
    }

    #[test]
    fn truncated_packets_are_malformed() {
        assert_eq!(client(cb::play::COMMANDS, &[2, 0]), Err(Malformed));
        assert_eq!(client(cb::play::BLOCK_UPDATE, &[0; 4]), Err(Malformed));
        assert_eq!(client(cb::play::SET_ENTITY_DATA, &[1, 0]), Err(Malformed));
    }
}
