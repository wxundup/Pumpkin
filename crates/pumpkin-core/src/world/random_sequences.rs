use std::collections::HashMap;

use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::identifier::Identifier;
use pumpkin_util::random::xoroshiro128::Xoroshiro;
use pumpkin_util::random::{RandomGenerator, RandomImpl};

/// Vanilla `RandomSequence`: a saved Xoroshiro source.
pub struct RandomSequence {
    source: Xoroshiro,
}

impl RandomSequence {
    #[must_use]
    pub fn new(seed: i64, key: Option<&Identifier>) -> Self {
        Self {
            source: Xoroshiro::from_seed_and_key(
                seed as u64,
                key.map(ToString::to_string).as_deref(),
            ),
        }
    }

    pub fn random_between_inclusive(&mut self, min: i32, max: i32) -> i32 {
        if min >= max {
            return min;
        }
        self.source.next_inbetween_i32(min, max)
    }

    /// Runs `f` on this sequence's source and keeps the state it advanced to.
    pub fn with_random<T>(&mut self, f: impl FnOnce(&mut RandomGenerator) -> T) -> T {
        let source = std::mem::replace(&mut self.source, Xoroshiro::from_state(0, 0));
        let mut random = RandomGenerator::Xoroshiro(source);
        let result = f(&mut random);
        if let RandomGenerator::Xoroshiro(source) = random {
            self.source = source;
        }
        result
    }
}

/// Vanilla `RandomSequences`, saved as `random_sequences.dat`.
pub struct RandomSequences {
    salt: i32,
    include_world_seed: bool,
    include_sequence_id: bool,
    sequences: HashMap<String, RandomSequence>,
}

impl Default for RandomSequences {
    fn default() -> Self {
        Self::new()
    }
}

impl RandomSequences {
    #[must_use]
    pub fn new() -> Self {
        Self {
            salt: 0,
            include_world_seed: true,
            include_sequence_id: true,
            sequences: HashMap::new(),
        }
    }

    fn create_sequence(
        sequence: &Identifier,
        world_seed: i64,
        salt: i32,
        include_world_seed: bool,
        include_sequence_id: bool,
    ) -> RandomSequence {
        let seed = (if include_world_seed { world_seed } else { 0 }) ^ i64::from(salt);
        RandomSequence::new(seed, include_sequence_id.then_some(sequence))
    }

    pub fn get_or_create(&mut self, sequence: &Identifier, world_seed: i64) -> &mut RandomSequence {
        let salt = self.salt;
        let include_world_seed = self.include_world_seed;
        let include_sequence_id = self.include_sequence_id;
        self.sequences
            .entry(sequence.to_string())
            .or_insert_with(|| {
                Self::create_sequence(
                    sequence,
                    world_seed,
                    salt,
                    include_world_seed,
                    include_sequence_id,
                )
            })
    }

    pub fn reset(&mut self, sequence: &Identifier, world_seed: i64) {
        let created = Self::create_sequence(
            sequence,
            world_seed,
            self.salt,
            self.include_world_seed,
            self.include_sequence_id,
        );
        self.sequences.insert(sequence.to_string(), created);
    }

    pub fn reset_with_options(
        &mut self,
        sequence: &Identifier,
        world_seed: i64,
        salt: i32,
        include_world_seed: bool,
        include_sequence_id: bool,
    ) {
        let created = Self::create_sequence(
            sequence,
            world_seed,
            salt,
            include_world_seed,
            include_sequence_id,
        );
        self.sequences.insert(sequence.to_string(), created);
    }

    pub fn clear(&mut self) -> usize {
        let count = self.sequences.len();
        self.sequences.clear();
        count
    }

    pub const fn set_seed_defaults(
        &mut self,
        salt: i32,
        include_world_seed: bool,
        include_sequence_id: bool,
    ) {
        self.salt = salt;
        self.include_world_seed = include_world_seed;
        self.include_sequence_id = include_sequence_id;
    }

    #[must_use]
    pub fn get_sequence_keys(&self) -> Vec<String> {
        self.sequences.keys().cloned().collect()
    }

    /// Decodes vanilla `RandomSequences.CODEC`, or `None` when the data is invalid.
    #[must_use]
    pub fn from_nbt(nbt: &NbtCompound) -> Option<Self> {
        let sequences = nbt
            .get_compound("sequences")?
            .child_tags
            .iter()
            .map(|(key, sequence)| {
                let key = Identifier::parse(key).ok()?.to_string();
                let &[lo, hi] = sequence.extract_compound()?.get_long_array("source")? else {
                    return None;
                };
                let source = Xoroshiro::from_state(lo as u64, hi as u64);
                Some((key, RandomSequence { source }))
            })
            .collect::<Option<_>>()?;
        Some(Self {
            salt: nbt.get_int("salt")?,
            include_world_seed: nbt.get_bool("include_world_seed").unwrap_or(true),
            include_sequence_id: nbt.get_bool("include_sequence_id").unwrap_or(true),
            sequences,
        })
    }

    #[must_use]
    pub fn to_nbt(&self) -> NbtCompound {
        let mut nbt = NbtCompound::new();
        nbt.put_int("salt", self.salt);
        // Vanilla `optionalFieldOf` with a default leaves the default value out.
        if !self.include_world_seed {
            nbt.put_bool("include_world_seed", false);
        }
        if !self.include_sequence_id {
            nbt.put_bool("include_sequence_id", false);
        }
        let mut sequences = NbtCompound::new();
        for (key, sequence) in &self.sequences {
            let (lo, hi) = sequence.source.state();
            let mut entry = NbtCompound::new();
            entry.put("source", NbtTag::LongArray(vec![lo as i64, hi as i64]));
            sequences.put_compound(key, entry);
        }
        nbt.put_compound("sequences", sequences);
        nbt
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Expected values come from running 26.3 `RandomSequences` against the server jar.
    #[test]
    fn sequences_match_vanilla_first_values() {
        let stone = Identifier::vanilla("blocks/stone").expect("valid identifier");
        let mut sequences = RandomSequences::new();
        sequences
            .get_or_create(&stone, 12345)
            .with_random(|random| {
                assert_eq!(random.next_i64(), 4_615_165_662_812_329_105);
                assert_eq!(random.next_bounded_i32(100), 60);
            });

        sequences.set_seed_defaults(7, false, false);
        sequences.clear();
        sequences
            .get_or_create(&stone, 12345)
            .with_random(|random| {
                assert_eq!(random.next_i64(), -427_546_222_996_335_712);
            });
    }
}
