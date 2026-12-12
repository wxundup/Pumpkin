//! Recipe displays and advancements.

use super::super::tables as t;
use super::item::{item_set, template};
use super::text;
use crate::net::java::multiversion::buf::{Malformed, Res, Tx, lookup};

/// What fills one slot of a shown recipe.
fn slot(tx: &mut Tx, depth: u8) -> Res<()> {
    if depth > 32 {
        return Err(Malformed);
    }
    let inner = |tx: &mut Tx| slot(tx, depth + 1);
    let kind = tx.read_var_int()?;
    match kind {
        // empty, any_fuel
        0 | 1 => tx.put_var_int(kind),
        // with_any_potion
        2 => {
            tx.put_var_int(kind);
            inner(tx)?;
        }
        // only_with_component. Without the component the client has nothing to show.
        3 => {
            let ((), display) = tx.sub(inner)?;
            if let Some(component) = lookup(t::DATA_COMPONENT, tx.read_var_int()?) {
                tx.put_var_int(kind);
                tx.put(&display);
                tx.put_var_int(component);
            } else {
                tx.put_var_int(0);
            }
        }
        // item
        4 => {
            tx.put_var_int(kind);
            tx.map_id(t::ITEM)?;
        }
        // item_stack
        5 => {
            tx.put_var_int(kind);
            template(tx)?;
        }
        6 if t::LAYOUT_26_3 => {
            tx.put_var_int(kind);
            item_set(tx)?;
        }
        // tag. 26.3 sends a holder set. 26.2 takes a tag name, so a list of items goes out as
        // a composite of item displays.
        6 => {
            let count = tx.read_var_int()?;
            if count == 0 {
                tx.put_var_int(kind);
                tx.copy_string()?;
            } else {
                let mut ids = Vec::new();
                for _ in 1..count {
                    if let Some(item) = lookup(t::ITEM, tx.read_var_int()?) {
                        ids.push(item);
                    }
                }
                tx.put_var_int(10);
                tx.put_var_int(ids.len() as i32);
                for item in ids {
                    tx.put_var_int(4);
                    tx.put_var_int(item);
                }
            }
        }
        // dyed, with_remainder
        7 | 9 => {
            tx.put_var_int(kind);
            inner(tx)?;
            inner(tx)?;
        }
        // smithing_trim: two displays and a trim pattern by registry id
        8 => {
            tx.put_var_int(kind);
            inner(tx)?;
            inner(tx)?;
            if tx.copy_var_int()? == 0 {
                return Err(Malformed);
            }
        }
        // composite
        10 => {
            tx.put_var_int(kind);
            tx.copy_list(inner)?;
        }
        _ => return Err(Malformed),
    }
    Ok(())
}

fn slots(tx: &mut Tx, count: usize) -> Res<()> {
    for _ in 0..count {
        slot(tx, 0)?;
    }
    Ok(())
}

pub fn recipe_display(tx: &mut Tx) -> Res<()> {
    match tx.copy_var_int()? {
        // crafting_shapeless: ingredients, result, station
        0 => {
            tx.copy_list(|tx| slot(tx, 0))?;
            slots(tx, 2)
        }
        // crafting_shaped: width, height, ingredients, result, station
        1 => {
            tx.copy_var_int()?;
            tx.copy_var_int()?;
            tx.copy_list(|tx| slot(tx, 0))?;
            slots(tx, 2)
        }
        // furnace: ingredient, fuel, result, station, duration, experience
        2 => {
            slots(tx, 4)?;
            tx.copy_var_int()?;
            tx.copy(4).map(drop)
        }
        // stonecutter
        3 => slots(tx, 3),
        // smithing
        4 => slots(tx, 5),
        _ => Err(Malformed),
    }
}

/// Item sets by name, then the stonecutter recipes.
pub fn update_recipes(tx: &mut Tx) -> Res<()> {
    tx.copy_list(|tx| {
        tx.copy_string()?;
        tx.filter_list(|tx| {
            let id = tx.read_var_int()?;
            let mapped =
                lookup(t::ITEM, id).filter(|mapped| lookup(t::ITEM_REVERSE, *mapped) == Some(id));
            if let Some(mapped) = mapped {
                tx.put_var_int(mapped);
            }
            Ok(mapped.is_some())
        })
    })?;
    // A recipe whose input has no item the client knows is left out.
    tx.filter_list(|tx| {
        let known = item_set(tx)?;
        slot(tx, 0)?;
        Ok(known)
    })
}

pub fn recipe_book_add(tx: &mut Tx) -> Res<()> {
    tx.filter_list(|tx| {
        tx.copy_var_int()?;
        recipe_display(tx)?;
        // Group, category and the ingredients the client checks against the inventory.
        tx.copy_var_int()?;
        tx.copy_var_int()?;
        let mut known = true;
        tx.copy_optional(|tx| {
            tx.copy_list(|tx| {
                known &= item_set(tx)?;
                Ok(())
            })
        })?;
        tx.copy(1)?;
        Ok(known)
    })
}

/// 26.3 sends the place of an advancement in the tree after its other fields. 26.2 takes it
/// at the end of the display.
pub fn advancements(tx: &mut Tx) -> Res<()> {
    tx.copy_bool()?;
    tx.copy_list(|tx| {
        tx.copy_string()?;
        tx.copy_optional(|tx| tx.copy_string().map(drop))?;
        let display = tx.copy_bool()?;
        if display {
            text::nbt(tx)?;
            text::nbt(tx)?;
            template(tx)?;
            tx.copy_var_int()?;
            let flags = tx.read_i32()?;
            tx.put(&flags.to_be_bytes());
            if flags & 1 != 0 {
                tx.copy_string()?;
            }
        }
        let ((), rest) = tx.sub(|tx| {
            tx.copy_list(|tx| tx.copy_list(|tx| tx.copy_string().map(drop)))?;
            tx.copy_bool().map(drop)
        })?;
        let position = tx.take(8)?;
        if t::LAYOUT_26_3 {
            tx.put(&rest);
            tx.put(position);
            return Ok(());
        }
        if display {
            tx.put(position);
        }
        tx.put(&rest);
        Ok(())
    })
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

    #[test]
    fn item_list_display_becomes_a_composite() {
        if t::LAYOUT_26_3 {
            return;
        }
        // A holder set of the two items 1 and 2.
        assert_eq!(
            run(&[6, 3, 1, 2], |tx| slot(tx, 0)),
            Ok(vec![10, 2, 4, 1, 4, 2])
        );
        // A tag keeps its name.
        assert_eq!(
            run(&[6, 0, 1, b'a'], |tx| slot(tx, 0)),
            Ok(vec![6, 1, b'a'])
        );
    }

    #[test]
    fn stonecutter_display_has_three_slots() {
        assert_eq!(
            run(&[3, 0, 4, 1, 1], recipe_display),
            Ok(vec![3, 0, 4, 1, 1])
        );
        assert_eq!(run(&[3, 0, 4], recipe_display), Err(Malformed));
        assert_eq!(run(&[9], recipe_display), Err(Malformed));
    }

    #[test]
    fn advancement_position_moves_into_the_display() {
        if t::LAYOUT_26_3 {
            return;
        }
        // No reset, one advancement "a" without parent, with a display: two empty text tags,
        // icon item 1 count 1, frame 0, flags 0. Then no requirements, telemetry, position.
        let mut input = vec![0, 1, 1, b'a', 0, 1, 8, 0, 0, 8, 0, 0, 1, 1, 0, 0, 0];
        input.extend([0, 0, 0, 0]);
        input.extend([0, 1]);
        input.extend([1, 2, 3, 4, 5, 6, 7, 8]);
        input.extend([0, 0, 1]);
        let mut expected = vec![0, 1, 1, b'a', 0, 1, 8, 0, 0, 8, 0, 0, 1, 1, 0, 0, 0];
        expected.extend([0, 0, 0, 0]);
        expected.extend([1, 2, 3, 4, 5, 6, 7, 8]);
        expected.extend([0, 1]);
        let mut tx = Tx::new(&input);
        assert_eq!(advancements(&mut tx), Ok(()));
        tx.copy_rest();
        expected.extend([0, 0, 1]);
        assert_eq!(tx.out, expected);
    }
}
