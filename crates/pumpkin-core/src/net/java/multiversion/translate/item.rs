//! Item stacks, their data components, particles and the id holders they share.

use pumpkin_data::data_component::DataComponent;
use pumpkin_data::particle::Particle;
use pumpkin_protocol::codec::data_component::deserialize;

use super::super::tables as t;
use super::text;
use crate::net::java::multiversion::buf::{Malformed, Res, Tx, lookup, put_var_int};

type Runs = &'static [(u32, u32, u32)];

/// A sound event holder: zero and an inline sound, or a registry id plus one.
pub fn sound_holder(tx: &mut Tx) -> Res<()> {
    let id = tx.read_var_int()?;
    if id == 0 {
        tx.put_var_int(0);
        tx.copy_string()?;
        return tx.copy_optional(|tx| tx.copy(4).map(drop));
    }
    let mapped = lookup(t::SOUND, id - 1).ok_or(Malformed)?;
    tx.put_var_int(mapped + 1);
    Ok(())
}

/// Before 26.4 the client always takes a sound.
fn optional_sound(tx: &mut Tx) -> Res<()> {
    if tx.read_bool()? {
        return sound_holder(tx);
    }
    silent_sound(tx);
    Ok(())
}

pub fn silent_sound(tx: &mut Tx) {
    tx.put_var_int(t::SILENT_SOUND + 1);
}

/// A holder set: zero and a tag name, or a count plus one and that many ids. Ids the client
/// lacks are left out, and so are stand-ins, which would add their look-alike to the set.
///
/// Returns whether the set can still match something: it is a tag or has an id left.
pub fn holder_set(tx: &mut Tx, forward: Runs, reverse: Runs) -> Res<bool> {
    let count = tx.read_var_int()?;
    if count == 0 {
        tx.put_var_int(0);
        tx.copy_string()?;
        return Ok(true);
    }
    let mut ids = Vec::new();
    for _ in 1..count {
        let id = tx.read_var_int()?;
        if let Some(mapped) = lookup(forward, id)
            && lookup(reverse, mapped) == Some(id)
        {
            ids.push(mapped);
        }
    }
    tx.put_var_int(ids.len() as i32 + 1);
    for id in &ids {
        tx.put_var_int(*id);
    }
    Ok(!ids.is_empty())
}

pub fn item_set(tx: &mut Tx) -> Res<bool> {
    holder_set(tx, t::ITEM, t::ITEM_REVERSE)
}

/// A holder set of a registry that is equal in both versions.
fn same_set(tx: &mut Tx) -> Res<()> {
    let count = tx.copy_var_int()?;
    if count == 0 {
        tx.copy_string()?;
    }
    for _ in 1..count {
        tx.copy_var_int()?;
    }
    Ok(())
}

/// An item stack that may be empty: count, then item and components when the count is positive.
pub fn stack(tx: &mut Tx) -> Res<()> {
    if tx.copy_var_int()? > 0 {
        tx.map_id(t::ITEM)?;
        patch(tx)?;
    }
    Ok(())
}

/// An item stack template: item, count, components.
pub fn template(tx: &mut Tx) -> Res<()> {
    tx.map_id(t::ITEM)?;
    tx.copy_var_int()?;
    patch(tx)
}

fn kind(id: i32) -> Res<DataComponent> {
    u8::try_from(id)
        .ok()
        .and_then(DataComponent::try_from_id)
        .ok_or(Malformed)
}

/// The length of one component value. Pumpkin's own reader finds where it ends.
fn extent(kind: DataComponent, input: &[u8]) -> Res<usize> {
    let mut rest = input;
    deserialize(kind, &mut rest).map_err(|_| Malformed)?;
    Ok(input.len() - rest.len())
}

/// One component value for the client, or `None` when the client gets the item without it.
fn component_value(id: i32, tx: &mut Tx) -> Res<Option<Vec<u8>>> {
    let kind = kind(id)?;
    let value = tx.take(extent(kind, tx.input)?)?;
    let mut sub = Tx::new(value);
    // A value this module cannot rewrite costs the component, not the packet.
    Ok(match component(kind, &mut sub) {
        Ok(true) if sub.input.is_empty() => Some(sub.out),
        _ => None,
    })
}

/// The component list of a stack: added values, then the ids of removed components.
fn patch(tx: &mut Tx) -> Res<()> {
    let added = tx.read_len()?;
    let removed = tx.read_len()?;
    let mut kept = 0;
    let mut body = Vec::new();
    for _ in 0..added {
        let id = tx.read_var_int()?;
        let value = component_value(id, tx)?;
        if let (Some(mapped), Some(value)) = (lookup(t::DATA_COMPONENT, id), value) {
            kept += 1;
            put_var_int(&mut body, mapped);
            body.extend_from_slice(&value);
        }
    }
    let mut gone = Vec::new();
    for _ in 0..removed {
        if let Some(mapped) = lookup(t::DATA_COMPONENT, tx.read_var_int()?) {
            gone.push(mapped);
        }
    }
    tx.put_var_int(kept);
    tx.put_var_int(gone.len() as i32);
    tx.put(&body);
    for id in gone {
        tx.put_var_int(id);
    }
    Ok(())
}

/// A list of typed component values, as in a trade cost.
pub fn exact_components(tx: &mut Tx) -> Res<()> {
    tx.filter_list(|tx| {
        let id = tx.read_var_int()?;
        let value = component_value(id, tx)?;
        let (Some(mapped), Some(value)) = (lookup(t::DATA_COMPONENT, id), value) else {
            return Ok(false);
        };
        tx.put_var_int(mapped);
        tx.put(&value);
        Ok(true)
    })
}

/// Whether a component value holds ids of registries that differ between the versions.
pub const fn holds_ids(kind: DataComponent) -> bool {
    use DataComponent as C;
    matches!(
        kind,
        C::UseRemainder
            | C::SulfurCubeContent
            | C::Container
            | C::BundleContents
            | C::ChargedProjectiles
            | C::PotDecorations
            | C::EntityData
            | C::BlockEntityData
            | C::AttributeModifiers
            | C::TooltipDisplay
            | C::Consumable
            | C::DeathProtection
            | C::Equippable
            | C::Tool
            | C::Repairable
            | C::BreakSound
            | C::CanPlaceOn
            | C::CanBreak
            | C::BlocksAttacks
            | C::PiercingWeapon
            | C::KineticWeapon
            | C::Instrument
            | C::JukeboxPlayable
            | C::BlockTransformer
            | C::MobVisibility
    )
}

/// Rewrites one component value. `false` drops the component.
#[expect(clippy::too_many_lines)]
fn component(kind: DataComponent, tx: &mut Tx) -> Res<bool> {
    use DataComponent as C;
    match kind {
        C::CustomName | C::ItemName => text::nbt(tx)?,
        C::Lore => tx.copy_list(text::nbt)?,
        C::UseRemainder | C::SulfurCubeContent => template(tx)?,
        C::Container => tx.copy_list(|tx| tx.copy_optional(template))?,
        C::BundleContents | C::ChargedProjectiles => tx.copy_list(template)?,
        C::PotDecorations => {
            for _ in 0..4 {
                tx.copy_optional(template)?;
            }
        }
        C::EntityData | C::BlockEntityData => {
            let table = if matches!(kind, C::EntityData) {
                t::ENTITY_TYPE
            } else {
                t::BLOCK_ENTITY_TYPE
            };
            if tx.map_var_int(table)?.is_none() {
                return Ok(false);
            }
            tx.copy_nbt()?;
        }
        // Attribute, modifier id, amount and operation, slot group, and how the tooltip shows it.
        C::AttributeModifiers => tx.filter_list(|tx| {
            let known = tx.map_var_int(t::ATTRIBUTE)?.is_some();
            tx.copy_string()?;
            tx.copy(8)?;
            tx.copy_var_int()?;
            tx.copy_var_int()?;
            if tx.copy_var_int()? == 2 {
                text::nbt(tx)?;
            }
            Ok(known)
        })?,
        C::TooltipDisplay => {
            // Whether a line is split. Only 26.4 has it.
            tx.read_bool()?;
            tx.copy_bool()?;
            tx.filter_list(|tx| Ok(tx.map_var_int(t::DATA_COMPONENT)?.is_some()))?;
        }
        C::Consumable => {
            tx.copy(4)?;
            tx.copy_var_int()?;
            optional_sound(tx)?;
            tx.copy_bool()?;
            tx.copy_list(consume_effect)?;
        }
        C::DeathProtection => tx.copy_list(consume_effect)?,
        C::Equippable => {
            tx.copy_var_int()?;
            optional_sound(tx)?;
            tx.copy_optional(|tx| tx.copy_string().map(drop))?;
            tx.copy_optional(|tx| tx.copy_string().map(drop))?;
            tx.copy_optional(|tx| {
                holder_set(tx, t::ENTITY_TYPE, t::ENTITY_TYPE_REVERSE).map(drop)
            })?;
            tx.copy(5)?;
            sound_holder(tx)?;
        }
        C::Tool => {
            tx.copy_list(|tx| {
                holder_set(tx, t::BLOCK, t::BLOCK_REVERSE)?;
                tx.copy_optional(|tx| tx.copy(4).map(drop))?;
                tx.copy_optional(|tx| tx.copy(1).map(drop))
            })?;
            tx.copy(4)?;
            tx.copy_var_int()?;
            tx.copy_bool()?;
        }
        C::Repairable => {
            item_set(tx)?;
        }
        C::BreakSound => sound_holder(tx)?,
        C::CanPlaceOn | C::CanBreak => {
            let mut readable = true;
            tx.copy_list(|tx| {
                tx.copy_optional(|tx| holder_set(tx, t::BLOCK, t::BLOCK_REVERSE).map(drop))?;
                // Block properties by name: an exact value, or a range of two optional values.
                tx.copy_optional(|tx| {
                    tx.copy_list(|tx| {
                        tx.copy_string()?;
                        let text = |tx: &mut Tx| tx.copy_string().map(drop);
                        if tx.copy_bool()? {
                            text(tx)
                        } else {
                            tx.copy_optional(text)?;
                            tx.copy_optional(text)
                        }
                    })
                })?;
                tx.copy_optional(text::nbt)?;
                exact_components(tx)?;
                // shortcut: partial component predicates are not rewritten and cost the
                // component; rewrite them when an item on the server uses one.
                readable &= tx.copy_var_int()? == 0;
                Ok(())
            })?;
            return Ok(readable);
        }
        C::BlocksAttacks => {
            tx.copy(8)?;
            tx.copy_list(|tx| {
                tx.copy(4)?;
                tx.copy_optional(same_set)?;
                tx.copy(8).map(drop)
            })?;
            tx.copy(12)?;
            tx.copy_optional(same_set)?;
            tx.copy_optional(sound_holder)?;
            tx.copy_optional(sound_holder)?;
        }
        C::PiercingWeapon => {
            tx.copy(2)?;
            tx.copy_optional(sound_holder)?;
            tx.copy_optional(sound_holder)?;
        }
        C::KineticWeapon => {
            tx.copy_var_int()?;
            tx.copy_var_int()?;
            for _ in 0..3 {
                tx.copy_optional(|tx| {
                    tx.copy_var_int()?;
                    tx.copy(8).map(drop)
                })?;
            }
            tx.copy(8)?;
            tx.copy_optional(sound_holder)?;
            tx.copy_optional(sound_holder)?;
        }
        C::PotionContents => {
            tx.copy_optional(|tx| tx.map_id(t::POTION).map(drop))?;
            tx.copy_optional(|tx| tx.copy(4).map(drop))?;
            tx.copy_list(|tx| {
                tx.map_id(t::MOB_EFFECT)?;
                effect_details(tx, 0)
            })?;
            tx.copy_optional(|tx| tx.copy_string().map(drop))?;
        }
        C::SuspiciousStewEffects => tx.copy_list(|tx| {
            tx.map_id(t::MOB_EFFECT)?;
            tx.copy_var_int().map(drop)
        })?,
        C::MobVisibility => {
            holder_set(tx, t::ENTITY_TYPE, t::ENTITY_TYPE_REVERSE)?;
            tx.copy(4)?;
        }
        // shortcut: 26.4 changed its layout, and only an item with its own value is sent one;
        // rewrite it when a server item has one.
        C::BlockTransformer => return Ok(false),
        // An instrument by registry id plus one, or zero and its sound, use time, range,
        // durability cost and description. 26.2 has no durability cost.
        C::Instrument => {
            if tx.copy_var_int()? == 0 {
                sound_holder(tx)?;
                tx.copy(8)?;
                let cost = tx.read_var_int()?;
                if t::LAYOUT_26_3 {
                    tx.put_var_int(cost);
                }
                text::nbt(tx)?;
            }
        }
        // A song by registry id plus one, or zero and its sound, description, length and
        // comparator output.
        C::JukeboxPlayable => {
            if tx.copy_var_int()? == 0 {
                sound_holder(tx)?;
                text::nbt(tx)?;
                tx.copy(4)?;
                tx.copy_var_int()?;
            }
        }
        _ => tx.copy_rest(),
    }
    Ok(true)
}

fn consume_effect(tx: &mut Tx) -> Res<()> {
    match tx.copy_var_int()? {
        // apply_effects
        0 => {
            tx.copy_list(|tx| {
                tx.map_id(t::MOB_EFFECT)?;
                effect_details(tx, 0)
            })?;
            tx.copy(4)?;
        }
        // remove_effects
        1 => drop(holder_set(tx, t::MOB_EFFECT, t::MOB_EFFECT_REVERSE)?),
        // clear_all_effects
        2 => {}
        // teleport_randomly
        3 => {
            tx.copy(4)?;
        }
        // play_sound
        4 => sound_holder(tx)?,
        _ => return Err(Malformed),
    }
    Ok(())
}

/// Amplifier, duration, three flags and an optional hidden effect of the same shape.
fn effect_details(tx: &mut Tx, depth: u8) -> Res<()> {
    tx.copy_var_int()?;
    tx.copy_var_int()?;
    tx.copy(3)?;
    if tx.copy_bool()? {
        if depth > 16 {
            return Err(Malformed);
        }
        effect_details(tx, depth + 1)?;
    }
    Ok(())
}

/// A particle id and its options.
pub fn particle(tx: &mut Tx) -> Res<()> {
    let id = tx.read_var_int()?;
    let Some(mapped) = lookup(t::PARTICLE, id) else {
        // No stand-in of the same shape: a plain puff, without the options.
        tx.sub(|tx| options(id, tx))?;
        tx.put_var_int(t::PARTICLE_FALLBACK);
        return Ok(());
    };
    tx.put_var_int(mapped);
    options(id, tx)
}

fn options(id: i32, tx: &mut Tx) -> Res<()> {
    use Particle as P;
    let Some(particle) = u16::try_from(id).ok().and_then(P::from_id) else {
        return Err(Malformed);
    };
    match particle {
        P::Block | P::BlockMarker | P::FallingDust | P::DustPillar | P::BlockCrumble => {
            tx.map_id(t::BLOCK_STATE)?;
        }
        P::Geyser
        | P::GeyserPlume
        | P::DragonBreath
        | P::EntityEffect
        | P::TintedLeaves
        | P::SculkCharge
        | P::Flash => {
            tx.copy(4)?;
        }
        P::GeyserBase | P::GeyserPoof | P::Dust | P::Effect | P::InstantEffect => {
            tx.copy(8)?;
        }
        P::DustColorTransition => {
            tx.copy(12)?;
        }
        P::Item => template(tx)?,
        // A block position or an entity with a height, then the travel time.
        P::Vibration => {
            match tx.copy_var_int()? {
                0 => {
                    tx.copy(8)?;
                }
                1 => {
                    tx.copy_var_int()?;
                    tx.copy(4)?;
                }
                _ => return Err(Malformed),
            }
            tx.copy_var_int()?;
        }
        P::Trail => {
            tx.copy(28)?;
            tx.copy_var_int()?;
        }
        P::Shriek => {
            tx.copy_var_int()?;
        }
        // The pop chance and the radius. Only 26.4 has them.
        P::BubbleColumnUp | P::CurrentDown => {
            tx.take(4)?;
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(input: &[u8], f: impl FnOnce(&mut Tx) -> Res<()>) -> Res<Vec<u8>> {
        let mut tx = Tx::new(input);
        f(&mut tx)?;
        if tx.input.is_empty() {
            Ok(tx.out)
        } else {
            Err(Malformed)
        }
    }

    fn var_int(value: i32) -> Vec<u8> {
        let mut out = Vec::new();
        put_var_int(&mut out, value);
        out
    }

    fn item(name: &str) -> i32 {
        i32::from(pumpkin_data::item::Item::from_registry_key(name).map_or(0, |item| item.id))
    }

    #[test]
    fn empty_stack_stays_empty() {
        assert_eq!(run(&[0], stack), Ok(vec![0]));
    }

    #[test]
    fn stack_gets_the_item_id_of_the_client() {
        let bricks = item("snow_bricks");
        let mut input = vec![3];
        input.extend(var_int(bricks));
        input.extend([0, 0]);
        let out = run(&input, stack).unwrap_or_default();
        let mut expected = vec![3];
        expected.extend(var_int(lookup(t::ITEM, bricks).unwrap_or(-1)));
        expected.extend([0, 0]);
        assert_eq!(out, expected);
        assert_ne!(lookup(t::ITEM, bricks), Some(bricks));
    }

    #[test]
    fn component_only_the_server_has_is_left_out() {
        if t::LAYOUT_26_3 {
            return;
        }
        // One added component, `waxed`, which has no value bytes and no 26.2 id.
        let waxed = i32::from(DataComponent::Waxed.to_id());
        assert_eq!(lookup(t::DATA_COMPONENT, waxed), None);
        let mut input = vec![1, 1, 1, 0];
        input.extend(var_int(waxed));
        assert_eq!(run(&input, stack), Ok(vec![1, 1, 0, 0]));
    }

    #[test]
    fn damage_component_is_kept() {
        let damage = i32::from(DataComponent::Damage.to_id());
        let mut input = vec![1, 1, 1, 0];
        input.extend(var_int(damage));
        input.push(7);
        let mut expected = vec![1, 1, 1, 0];
        expected.extend(var_int(lookup(t::DATA_COMPONENT, damage).unwrap_or(-1)));
        expected.push(7);
        assert_eq!(run(&input, stack), Ok(expected));
    }

    #[test]
    fn renamed_component_keeps_its_place() {
        // 26.3 calls it attack_animation, 26.2 swing_animation. `waxed` comes later in 26.3 only.
        let attack = i32::from(DataComponent::AttackAnimation.to_id());
        assert!(lookup(t::DATA_COMPONENT, attack).is_some());
    }

    fn value(kind: DataComponent, input: &[u8]) -> Option<Vec<u8>> {
        let mut tx = Tx::new(input);
        match component(kind, &mut tx) {
            Ok(true) if tx.input.is_empty() => Some(tx.out),
            _ => None,
        }
    }

    #[test]
    fn weapon_and_song_components_get_the_sound_ids_of_the_client() {
        let sound = (0..4000)
            .rev()
            .find_map(|id| lookup(t::SOUND, id).map(|old| (id, old)));
        let (new, old) = sound.unwrap_or_default();
        assert_ne!(new, old);
        let holder = |id: i32| var_int(id + 1);
        // Piercing weapon: two flags, a sound, no hit sound.
        let mut input = vec![1, 0, 1];
        input.extend(holder(new));
        input.push(0);
        let mut expected = vec![1, 0, 1];
        expected.extend(holder(old));
        expected.push(0);
        assert_eq!(value(DataComponent::PiercingWeapon, &input), Some(expected));
        // An inline instrument has no durability cost before 26.3.
        assert_eq!(value(DataComponent::JukeboxPlayable, &[3]), Some(vec![3]));
        let mut input = vec![0];
        input.extend(holder(new));
        input.extend([0; 8]);
        input.extend([5, 8, 0, 0]);
        let mut expected = vec![0];
        expected.extend(holder(old));
        expected.extend([0; 8]);
        if t::LAYOUT_26_3 {
            expected.push(5);
        }
        expected.extend([8, 0, 0]);
        assert_eq!(value(DataComponent::Instrument, &input), Some(expected));
    }

    #[test]
    fn block_list_of_can_break_drops_blocks_the_client_lacks() {
        // A block that 26.2 shows as a stand-in, and stone.
        let new = (0..4000)
            .find(|id| {
                lookup(t::BLOCK, *id).is_some_and(|old| lookup(t::BLOCK_REVERSE, old) != Some(*id))
            })
            .unwrap_or(0);
        let (bricks, stone) = (new, 1);
        assert_ne!(new, 0);
        // One predicate: the blocks `new` and stone, nothing else.
        let mut input = vec![1, 1];
        input.extend(var_int(3));
        input.extend(var_int(bricks));
        input.extend(var_int(stone));
        input.extend([0, 0, 0, 0]);
        let mut expected = vec![1, 1, 2];
        expected.extend(var_int(lookup(t::BLOCK, stone).unwrap_or(-1)));
        expected.extend([0, 0, 0, 0]);
        assert_eq!(value(DataComponent::CanBreak, &input), Some(expected));
        // A partial component predicate is not rewritten: the component is dropped.
        assert_eq!(
            value(DataComponent::CanBreak, &[1, 0, 0, 0, 0, 1, 0, 10, 0]),
            None
        );
    }

    #[test]
    fn truncated_stack_is_malformed() {
        assert_eq!(run(&[1], stack), Err(Malformed));
        assert_eq!(run(&[1, 1, 1, 0, 3], stack), Err(Malformed));
    }

    #[test]
    fn holder_set_drops_ids_without_an_exact_match() {
        let bricks = item("snow_bricks");
        let stone = item("stone");
        let mut input = var_int(3);
        input.extend(var_int(bricks));
        input.extend(var_int(stone));
        let mut expected = var_int(2);
        expected.extend(var_int(lookup(t::ITEM, stone).unwrap_or(-1)));
        assert_eq!(run(&input, |tx| item_set(tx).map(drop)), Ok(expected));
    }

    #[test]
    fn block_particle_gets_the_state_of_the_client() {
        let out = run(&[1, 1], particle).unwrap_or_default();
        assert_eq!(out, vec![1, 1]);
    }
}
