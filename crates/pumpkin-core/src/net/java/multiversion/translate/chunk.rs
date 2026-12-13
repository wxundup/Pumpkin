//! Chunk sections and light data.

use super::super::tables as t;
use super::text;
use crate::net::java::multiversion::buf::{Malformed, Res, Tx, lookup};

/// A bit set. 26.3 and newer send its bytes, lowest bits first. 26.2 takes 64-bit words.
pub fn bit_set(tx: &mut Tx) -> Res<()> {
    if t::LAYOUT_26_3 {
        return tx.copy_byte_array().map(drop);
    }
    let len = tx.read_len()?;
    let bytes = tx.take(len)?;
    tx.put_var_int(len.div_ceil(8) as i32);
    for word in bytes.chunks(8) {
        let mut value = [0; 8];
        for (target, byte) in value.iter_mut().rev().zip(word) {
            *target = *byte;
        }
        tx.put(&value);
    }
    Ok(())
}

/// Four bit sets, then the sky and block light arrays.
pub fn light(tx: &mut Tx) -> Res<()> {
    for _ in 0..4 {
        bit_set(tx)?;
    }
    for _ in 0..2 {
        tx.copy_list(|tx| tx.copy_byte_array().map(drop))?;
    }
    Ok(())
}

/// Chunk position, height maps, sections, block entities and light.
pub fn chunk(tx: &mut Tx) -> Res<()> {
    tx.copy(8)?;
    tx.copy_list(|tx| {
        tx.copy_var_int()?;
        let longs = tx.copy_len()?;
        tx.copy(longs.checked_mul(8).ok_or(Malformed)?).map(drop)
    })?;
    let len = tx.read_len()?;
    let mut data = Tx::new(tx.take(len)?);
    let mut beds = Vec::new();
    let mut sections = 0;
    while !data.input.is_empty() {
        section(&mut data, sections, &mut beds)?;
        sections += 1;
    }
    tx.put_var_int(data.out.len() as i32);
    tx.put(&data.out);
    // shortcut: the packet does not say how deep the world goes, so beds get their block
    // entity only in worlds of the two vanilla heights; track the dimension to cover others.
    let bottom = match sections {
        24 => -64,
        16 => 0,
        _ => {
            beds.clear();
            0
        }
    };
    let mut kept = Vec::new();
    for _ in 0..tx.read_len()? {
        let (kind, entity) = tx.sub(|tx| {
            tx.copy(3)?;
            let kind = tx.map_var_int(t::BLOCK_ENTITY_TYPE)?;
            text::nbt(tx)?;
            Ok(kind)
        })?;
        if kind.is_some() {
            kept.push(entity);
        }
    }
    tx.put_var_int((kept.len() + beds.len()) as i32);
    for entity in &kept {
        tx.put(entity);
    }
    // A block entity is its x and z in one byte, its y, its type and its data, here none.
    for (section, index) in beds {
        let y = bottom + section * 16 + (index >> 8) as i32;
        tx.put_u8(((index & 15) << 4 | (index >> 4 & 15)) as u8);
        tx.put(&(y as i16).to_be_bytes());
        tx.put_var_int(t::BED_ENTITY);
        tx.put_u8(0);
    }
    light(tx)
}

/// How many 64-bit words hold `entries` values of `bits` bits. A value never spans two words.
fn words(entries: usize, bits: u32) -> Res<usize> {
    let per_word = 64usize.checked_div(bits as usize).ok_or(Malformed)?;
    if per_word == 0 {
        return Err(Malformed);
    }
    Ok(entries.div_ceil(per_word))
}

/// Whether a client block state is a bed that the client draws through a block entity.
fn is_bed(state: i32) -> bool {
    t::BED_ENTITY >= 0
        && t::BED_STATES
            .iter()
            .any(|(first, count)| (state as u32).wrapping_sub(*first) < *count)
}

/// One section. `beds` gets the section number and block index of each bed found in it.
fn section(tx: &mut Tx, number: i32, beds: &mut Vec<(i32, usize)>) -> Res<()> {
    // Block count and fluid count.
    tx.copy(4)?;
    let bits = u32::from(tx.read_u8()?);
    match bits {
        0 => {
            tx.put_u8(0);
            tx.map_id(t::BLOCK_STATE)?;
        }
        1..=8 => {
            tx.put_u8(bits as u8);
            let mut palette = Vec::new();
            for _ in 0..tx.copy_len()? {
                palette.push(tx.map_id(t::BLOCK_STATE)?);
            }
            let data = tx.copy(words(4096, bits)? * 8)?;
            if palette.iter().any(|state| is_bed(*state)) {
                let per_word = (64 / bits) as usize;
                for (number_of_word, word) in data.chunks(8).enumerate() {
                    let word = word
                        .iter()
                        .fold(0u64, |word, byte| word << 8 | u64::from(*byte));
                    for slot in 0..per_word {
                        let entry = (word >> (slot as u32 * bits)) as usize & ((1 << bits) - 1);
                        let index = number_of_word * per_word + slot;
                        if index < 4096 && palette.get(entry).is_some_and(|state| is_bed(*state)) {
                            beds.push((number, index));
                        }
                    }
                }
            }
        }
        _ => {
            for (index, state) in direct_states(tx, bits)?.into_iter().enumerate() {
                if is_bed(state as i32) {
                    beds.push((number, index));
                }
            }
        }
    }
    biomes(tx)
}

/// The biomes of a section. 26.4 has one for each block, older clients one for each 4x4x4 cell.
/// They come from a synchronised registry, so their ids are the same for the client.
fn biomes(tx: &mut Tx) -> Res<()> {
    let bits = u32::from(tx.read_u8()?);
    if bits == 0 {
        tx.put_u8(0);
        return tx.copy_var_int().map(drop);
    }
    let mut server_palette = Vec::new();
    if bits <= 8 {
        for _ in 0..tx.read_len()? {
            server_palette.push(tx.read_var_int()?);
        }
    }
    let data = tx.take(words(4096, bits)? * 8)?;
    let per_word = (64 / bits) as usize;
    let mask = 1u64.checked_shl(bits).ok_or(Malformed)?.wrapping_sub(1);
    let mut palette = Vec::new();
    let mut cells = [0; 64];
    for (index, cell) in cells.iter_mut().enumerate() {
        // The client blends between the centres of the cells, and block 2 is at the centre.
        let block = |shift: usize| (index >> shift & 3) * 4 + 2;
        let block = block(4) << 8 | block(2) << 4 | block(0);
        let word = data.as_chunks::<8>().0[block / per_word];
        let value = u64::from_be_bytes(word) >> ((block % per_word) as u32 * bits) & mask;
        let biome = if bits <= 8 {
            *server_palette.get(value as usize).ok_or(Malformed)?
        } else {
            value as i32
        };
        *cell = palette
            .iter()
            .position(|known| *known == biome)
            .unwrap_or_else(|| {
                palette.push(biome);
                palette.len() - 1
            });
    }
    let bits_for = |count: usize| (count - 1).bit_width();
    let mut bits = bits_for(palette.len());
    if bits == 0 {
        tx.put_u8(0);
        tx.put_var_int(palette[0]);
        return Ok(());
    }
    if bits <= 3 {
        tx.put_u8(bits as u8);
        tx.put_var_int(palette.len() as i32);
        for biome in &palette {
            tx.put_var_int(*biome);
        }
    } else {
        bits = bits_for(pumpkin_data::biome::Biome::ALL.len());
        tx.put_u8(bits as u8);
        for cell in &mut cells {
            *cell = palette[*cell] as usize;
        }
    }
    for group in cells.chunks((64 / bits) as usize) {
        let word = group.iter().enumerate().fold(0u64, |word, (slot, cell)| {
            word | (*cell as u64) << (slot as u32 * bits)
        });
        tx.put(&word.to_be_bytes());
    }
    Ok(())
}

/// A section without a palette. The client packs state ids into fewer bits than the server.
fn direct_states(tx: &mut Tx, bits: u32) -> Res<Vec<u64>> {
    let (_, client_bits) = t::STATE_BITS;
    let mask = 1u64.checked_shl(bits).ok_or(Malformed)?.wrapping_sub(1);
    let per_word = (64 / bits) as usize;
    let client_per_word = (64 / client_bits) as usize;
    let mut states = Vec::with_capacity(4096);
    for _ in 0..words(4096, bits)? {
        let word = tx.read_u64()?;
        for index in 0..per_word {
            if states.len() < 4096 {
                let state = (word >> (index as u32 * bits)) & mask;
                let mapped = lookup(t::BLOCK_STATE, state as i32).ok_or(Malformed)?;
                states.push(mapped as u64);
            }
        }
    }
    tx.put_u8(client_bits as u8);
    for group in states.chunks(client_per_word) {
        let word = group.iter().enumerate().fold(0u64, |word, (index, state)| {
            word | state << (index as u32 * client_bits)
        });
        tx.put(&word.to_be_bytes());
    }
    Ok(states)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::java::multiversion::buf::put_var_int;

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
    fn bit_set_bytes_become_words() {
        if t::LAYOUT_26_3 {
            return;
        }
        // Bits 0 and 9 set: bytes 0x01, 0x02 become the word 0x0201.
        assert_eq!(
            run(&[2, 0x01, 0x02], bit_set),
            Ok(vec![1, 0, 0, 0, 0, 0, 0, 0x02, 0x01])
        );
        assert_eq!(run(&[0], bit_set), Ok(vec![0]));
        // Bit 64 is the lowest bit of the second word.
        let mut input = vec![9];
        input.extend([0; 8]);
        input.push(1);
        let mut expected = vec![2];
        expected.extend([0; 8]);
        expected.extend([0, 0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(run(&input, bit_set), Ok(expected));
    }

    #[test]
    fn single_state_section_is_mapped() {
        let (server_bits, _) = t::STATE_BITS;
        assert_eq!(server_bits, 16);
        let stone = [0, 1, 0, 0, 0, 1, 0, 0];
        assert_eq!(
            run(&stone, |tx| section(tx, 0, &mut Vec::new())),
            Ok(stone.to_vec())
        );
    }

    #[test]
    fn section_without_palette_is_repacked() {
        if t::LAYOUT_26_3 {
            return;
        }
        let mut input = vec![0, 1, 0, 0, 16];
        for _ in 0..1024 {
            // Four states of id 1 in 16 bits each.
            input.extend([0, 1, 0, 1, 0, 1, 0, 1]);
        }
        input.extend([0, 0]);
        let out = run(&input, |tx| section(tx, 0, &mut Vec::new())).unwrap_or_default();
        assert_eq!(out.get(..5), Some(&[0, 1, 0, 0, 15][..]));
        // Four states of id 1 in 15 bits each: bits 0, 15, 30 and 45.
        let word = (1u64 | 1 << 15 | 1 << 30 | 1 << 45).to_be_bytes();
        assert_eq!(out.get(5..13), Some(&word[..]));
        assert_eq!(out.len(), 5 + 1024 * 8 + 2);
    }

    #[test]
    fn beds_are_found_for_clients_that_need_a_block_entity() {
        let Some((first, _)) = t::BED_STATES.first() else {
            assert!(!is_bed(0));
            return;
        };
        let bed = (0..1 << t::STATE_BITS.0)
            .find(|state| lookup(t::BLOCK_STATE, *state) == Some(*first as i32))
            .unwrap_or(0);
        // A palette of air and the bed, four bits per block, the bed at block 17.
        let mut input = vec![0, 1, 0, 0, 4, 2, 0];
        put_var_int(&mut input, bed);
        let mut data = [0u8; 2048];
        data[15] = 0x10;
        input.extend(data);
        input.extend([0, 0]);
        let mut beds = Vec::new();
        assert!(run(&input, |tx| section(tx, 3, &mut beds)).is_ok());
        assert_eq!(beds, vec![(3, 17)]);
    }

    #[test]
    fn block_biomes_become_cells() {
        let mut input = vec![1, 2, 5, 7];
        input.extend([0; 256]);
        input.extend([0xff; 256]);
        let mut expected = vec![1, 2, 5, 7];
        expected.extend([0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0]);
        assert_eq!(run(&input, biomes), Ok(expected));

        // Sixteen columns with a biome each do not fit a client palette.
        let mut input = vec![4, 16];
        input.extend(0..16);
        for index in 0..256u64 {
            let row = index & 15;
            let word = (0..16).fold(0u64, |word, x| word | (row / 4 * 4 + x / 4) << (x * 4));
            input.extend(word.to_be_bytes());
        }
        let out = run(&input, biomes).unwrap_or_default();
        assert_eq!(out.first(), Some(&7));
        let first = (0..9).fold(0u64, |word, cell| word | cell << (cell * 7));
        assert_eq!(out.get(1..9), Some(&first.to_be_bytes()[..]));
        assert_eq!(out.len(), 1 + 64usize.div_ceil(9) * 8);
    }

    #[test]
    fn truncated_section_is_malformed() {
        assert_eq!(
            run(&[0, 1, 0, 0, 4, 1, 0], |tx| section(tx, 0, &mut Vec::new())),
            Err(Malformed)
        );
    }
}
