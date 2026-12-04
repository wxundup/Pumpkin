//! Chunk sections and light data.

use super::super::buf::{Malformed, Res, Tx, lookup};
use super::super::tables_26_2 as t;
use super::text;

/// A bit set. 26.3 sends its bytes, lowest bits first. 26.2 takes 64-bit words.
pub fn bit_set(tx: &mut Tx) -> Res<()> {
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
    while !data.input.is_empty() {
        section(&mut data)?;
    }
    tx.put_var_int(data.out.len() as i32);
    tx.put(&data.out);
    // Block entity types are equal in both versions.
    tx.copy_list(|tx| {
        tx.copy(3)?;
        tx.copy_var_int()?;
        text::nbt(tx)
    })?;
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

fn section(tx: &mut Tx) -> Res<()> {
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
            tx.copy_list(|tx| tx.map_id(t::BLOCK_STATE).map(drop))?;
            tx.copy(words(4096, bits)? * 8)?;
        }
        _ => direct_states(tx, bits)?,
    }
    // Biomes come from a synchronised registry, so their ids are the same for the client.
    let bits = u32::from(tx.copy_u8()?);
    match bits {
        0 => {
            tx.copy_var_int()?;
        }
        1..=3 => {
            tx.copy_list(|tx| tx.copy_var_int().map(drop))?;
            tx.copy(words(64, bits)? * 8)?;
        }
        _ => {
            tx.copy(words(64, bits)? * 8)?;
        }
    }
    Ok(())
}

/// A section without a palette. The client packs state ids into fewer bits than the server.
fn direct_states(tx: &mut Tx, bits: u32) -> Res<()> {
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

    #[test]
    fn bit_set_bytes_become_words() {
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
        // 26.3 has block states that 26.2 lacks, so the highest id must change.
        let (server_bits, _) = t::STATE_BITS;
        assert_eq!(server_bits, 16);
        let stone = [0, 1, 0, 0, 0, 1, 0, 0];
        assert_eq!(run(&stone, section), Ok(stone.to_vec()));
    }

    #[test]
    fn section_without_palette_is_repacked() {
        let mut input = vec![0, 1, 0, 0, 16];
        for _ in 0..1024 {
            // Four states of id 1 in 16 bits each.
            input.extend([0, 1, 0, 1, 0, 1, 0, 1]);
        }
        input.extend([0, 0]);
        let out = run(&input, section).unwrap_or_default();
        assert_eq!(out.get(..5), Some(&[0, 1, 0, 0, 15][..]));
        // Four states of id 1 in 15 bits each: bits 0, 15, 30 and 45.
        let word = (1u64 | 1 << 15 | 1 << 30 | 1 << 45).to_be_bytes();
        assert_eq!(out.get(5..13), Some(&word[..]));
        assert_eq!(out.len(), 5 + 1024 * 8 + 2);
    }

    #[test]
    fn truncated_section_is_malformed() {
        assert_eq!(run(&[0, 1, 0, 0, 4, 1, 0], section), Err(Malformed));
    }
}
