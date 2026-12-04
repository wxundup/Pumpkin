//! Text components. They are NBT and name items and entities in their hover events. A client
//! that does not know such a name cannot read the text and leaves the server.

use super::super::tables as t;
use crate::net::java::multiversion::buf::{Malformed, Res, Tx};

/// A nameless network NBT tag. Hover events anywhere inside it are made safe for the client.
pub fn nbt(tx: &mut Tx) -> Res<()> {
    let kind = tx.copy_u8()?;
    value(kind, tx, 0)
}

fn string<'a>(tx: &mut Tx<'a>) -> Res<&'a [u8]> {
    let len = tx
        .take(2)?
        .iter()
        .fold(0, |len, byte| len << 8 | usize::from(*byte));
    tx.take(len)
}

fn put_string(out: &mut Vec<u8>, value: &[u8]) {
    out.extend_from_slice(&(value.len() as u16).to_be_bytes());
    out.extend_from_slice(value);
}

fn value(kind: u8, tx: &mut Tx, depth: u32) -> Res<()> {
    if depth > 512 {
        return Err(Malformed);
    }
    match kind {
        0 => {}
        1 => drop(tx.copy(1)?),
        2 => drop(tx.copy(2)?),
        3 | 5 => drop(tx.copy(4)?),
        4 | 6 => drop(tx.copy(8)?),
        7 | 11 | 12 => {
            let width = match kind {
                7 => 1,
                11 => 4,
                _ => 8,
            };
            let len = tx.read_i32()?;
            tx.put(&len.to_be_bytes());
            let len = usize::try_from(len).map_err(|_| Malformed)?;
            tx.copy(len.checked_mul(width).ok_or(Malformed)?)?;
        }
        8 => {
            let text = string(tx)?;
            put_string(&mut tx.out, text);
        }
        9 => {
            let element = tx.copy_u8()?;
            let len = tx.read_i32()?;
            tx.put(&len.to_be_bytes());
            let len = usize::try_from(len).map_err(|_| Malformed)?;
            if len > tx.input.len() && element != 0 {
                return Err(Malformed);
            }
            for _ in 0..len {
                value(element, tx, depth + 1)?;
            }
        }
        10 => loop {
            let element = tx.read_u8()?;
            if element == 0 {
                tx.put_u8(0);
                break;
            }
            let name = string(tx)?;
            let (keep, bytes) = tx.sub(|tx| {
                if element == 10 && name == b"hover_event" {
                    hover(tx, depth + 1)
                } else {
                    value(element, tx, depth + 1).map(|()| true)
                }
            })?;
            if keep {
                tx.put_u8(element);
                put_string(&mut tx.out, name);
                tx.put(&bytes);
            }
        },
        _ => return Err(Malformed),
    }
    Ok(())
}

fn stand_in(table: &'static [(&str, &str)], name: &[u8]) -> Option<&'static str> {
    let name = name.strip_prefix(b"minecraft:").unwrap_or(name);
    table
        .iter()
        .find(|(new, _)| new.as_bytes() == name)
        .map(|(_, old)| *old)
}

/// The fields of a hover event. `false` when the client could not read it in any form.
fn hover(tx: &mut Tx, depth: u32) -> Res<bool> {
    let mut entries = Vec::new();
    loop {
        let element = tx.read_u8()?;
        if element == 0 {
            break;
        }
        let name = string(tx)?;
        let plain = tx.input;
        let ((), bytes) = tx.sub(|tx| value(element, tx, depth + 1))?;
        // A string value: its bytes after the length.
        let text = (element == 8).then(|| plain.get(2..bytes.len())).flatten();
        entries.push((element, name, bytes, text));
    }
    let action = entries
        .iter()
        .find(|(_, name, _, _)| *name == b"action")
        .and_then(|(_, _, _, text)| *text);
    let table = match action {
        Some(b"show_item") => t::ITEM_NAMES,
        Some(b"show_entity") => t::ENTITY_NAMES,
        _ => &[],
    };
    for (element, name, bytes, text) in entries {
        // Components are written by name too, and 26.3 has some that 26.2 cannot read.
        if action == Some(b"show_item") && name == b"components" {
            continue;
        }
        tx.put_u8(element);
        put_string(&mut tx.out, name);
        match text
            .filter(|_| name == b"id")
            .and_then(|id| stand_in(table, id))
        {
            Some("") => return Ok(false),
            Some(old) => put_string(&mut tx.out, format!("minecraft:{old}").as_bytes()),
            None => tx.put(&bytes),
        }
    }
    tx.put_u8(0);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(out: &mut Vec<u8>, kind: u8, name: &str) {
        out.push(kind);
        put_string(out, name.as_bytes());
    }

    fn text_entry(out: &mut Vec<u8>, name: &str, value: &str) {
        entry(out, 8, name);
        put_string(out, value.as_bytes());
    }

    /// `{text:"x",hover_event:{action:<action>,id:<id>,components:{}}}`
    fn hover_text(action: &str, id: &str, components: bool) -> Vec<u8> {
        let mut out = vec![10];
        text_entry(&mut out, "text", "x");
        entry(&mut out, 10, "hover_event");
        text_entry(&mut out, "action", action);
        text_entry(&mut out, "id", id);
        if components {
            entry(&mut out, 10, "components");
            out.push(0);
        }
        out.extend([0, 0]);
        out
    }

    fn run(input: &[u8]) -> Res<Vec<u8>> {
        let mut tx = Tx::new(input);
        nbt(&mut tx)?;
        if tx.input.is_empty() {
            Ok(tx.out)
        } else {
            Err(Malformed)
        }
    }

    #[test]
    fn text_without_hover_is_unchanged() {
        let mut input = vec![10];
        text_entry(&mut input, "text", "x");
        entry(&mut input, 9, "extra");
        input.extend([8, 0, 0, 0, 1, 0, 1, b'y']);
        input.push(0);
        assert_eq!(run(&input), Ok(input.clone()));
        assert_eq!(run(&[8, 0, 1, b'a']), Ok(vec![8, 0, 1, b'a']));
    }

    #[test]
    fn hover_item_gets_the_stand_in_and_loses_components() {
        assert_eq!(
            run(&hover_text("show_item", "minecraft:poplar_planks", true)),
            Ok(hover_text("show_item", "minecraft:birch_planks", false))
        );
        let known = hover_text("show_item", "minecraft:stone", false);
        assert_eq!(run(&known), Ok(known.clone()));
    }

    #[test]
    fn hover_entity_gets_the_stand_in() {
        assert_eq!(
            run(&hover_text("show_entity", "minecraft:cushion", false)),
            Ok(hover_text("show_entity", "minecraft:item_display", false))
        );
        assert_eq!(stand_in(&[("a", "")], b"minecraft:a"), Some(""));
    }

    #[test]
    fn truncated_tag_is_malformed() {
        assert_eq!(run(&[10, 8, 0, 4, b't']), Err(Malformed));
        assert_eq!(run(&[9, 10, 0, 0, 0, 9]), Err(Malformed));
    }
}
