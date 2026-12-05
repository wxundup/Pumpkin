use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
pub use pumpkin_data::statistic::{CustomStatistic, StatisticCategory};
use pumpkin_data::{Block, BlockId};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use rustc_hash::FxHashMap;
use tracing::warn;

fn stat_key(category: StatisticCategory, stat: i32) -> Option<String> {
    let raw = u16::try_from(stat).ok();
    let name = match category {
        StatisticCategory::Mined => Block::from_id(BlockId::new(raw?)?).name,
        StatisticCategory::Crafted
        | StatisticCategory::Used
        | StatisticCategory::Broken
        | StatisticCategory::PickedUp
        | StatisticCategory::Dropped => Item::from_id(raw?)?.registry_key,
        StatisticCategory::Killed | StatisticCategory::KilledBy => {
            EntityType::from_raw(raw?)?.resource_name
        }
        StatisticCategory::Custom => {
            return CustomStatistic::from_i32(stat).map(|s| s.registry_key().to_string());
        }
    };
    Some(format!("minecraft:{name}"))
}

fn stat_id(category: StatisticCategory, key: &str) -> Option<i32> {
    match category {
        StatisticCategory::Mined => Block::from_name(key).map(|b| i32::from(b.id.as_u16())),
        StatisticCategory::Crafted
        | StatisticCategory::Used
        | StatisticCategory::Broken
        | StatisticCategory::PickedUp
        | StatisticCategory::Dropped => Item::from_registry_key(key).map(|i| i32::from(i.id)),
        StatisticCategory::Killed | StatisticCategory::KilledBy => {
            EntityType::from_name(key).map(|e| i32::from(e.id))
        }
        StatisticCategory::Custom => CustomStatistic::from_registry_key(key).map(|s| s as i32),
    }
}

#[derive(Default)]
pub struct Statistics {
    /// (Category ID, Statistic ID) -> Value
    pub stats: FxHashMap<(i32, i32), i32>,
}

impl Statistics {
    pub fn increment(&mut self, category: StatisticCategory, stat: i32, amount: i32) {
        let entry = self.stats.entry((category as i32, stat)).or_insert(0);
        *entry = entry.saturating_add(amount);
    }

    pub fn increment_custom(&mut self, stat: CustomStatistic, amount: i32) {
        self.increment(StatisticCategory::Custom, stat as i32, amount);
    }

    pub fn set(&mut self, category: StatisticCategory, stat: i32, value: i32) {
        self.stats.insert((category as i32, stat), value);
    }

    #[must_use]
    pub fn get(&self, category: StatisticCategory, stat: i32) -> i32 {
        *self.stats.get(&(category as i32, stat)).unwrap_or(&0)
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        let mut stats_compound = NbtCompound::new();
        for (&(category, stat), value) in &self.stats {
            let Some(category) = StatisticCategory::from_i32(category) else {
                continue;
            };
            let Some(key) = stat_key(category, stat) else {
                continue;
            };
            let name = category.registry_key();
            if !stats_compound.has(name) {
                stats_compound.put_compound(name, NbtCompound::new());
            }
            if let Some(NbtTag::Compound(entries)) = stats_compound.child_tags.get_mut(name) {
                entries.put_int(&key, *value);
            }
        }
        nbt.put_compound("Statistics", stats_compound);
    }

    /// Also reads the `"category:stat": value` layout older Pumpkin versions kept in the `.dat`.
    pub fn read_nbt(&mut self, nbt: &NbtCompound) {
        let Some(stats_compound) = nbt.get_compound("Statistics") else {
            return;
        };
        for (key, tag) in &stats_compound.child_tags {
            match tag {
                NbtTag::Compound(entries) => {
                    let Some(category) = StatisticCategory::from_registry_key(key) else {
                        warn!("Skipping unknown stat category {key}");
                        continue;
                    };
                    for (name, value) in &entries.child_tags {
                        if let (NbtTag::Int(value), Some(stat)) = (value, stat_id(category, name)) {
                            self.increment(category, stat, *value);
                        } else {
                            warn!("Skipping unknown stat {key} {name}");
                        }
                    }
                }
                NbtTag::Int(value) => {
                    if let Some((category, stat)) = key.split_once(':')
                        && let (Ok(category), Ok(stat)) =
                            (category.parse::<i32>(), stat.parse::<i32>())
                    {
                        let entry = self.stats.entry((category, stat)).or_insert(0);
                        *entry = entry.saturating_add(*value);
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_round_trip_through_vanilla_names() {
        let mut stats = Statistics::default();
        stats.increment_custom(CustomStatistic::PlayTime, 1200);
        stats.increment(
            StatisticCategory::Mined,
            i32::from(Block::STONE.id.as_u16()),
            3,
        );
        stats.increment(
            StatisticCategory::Used,
            i32::from(Item::DIAMOND_SWORD.id),
            2,
        );
        stats.increment(
            StatisticCategory::KilledBy,
            i32::from(EntityType::ZOMBIE.id),
            1,
        );

        let mut nbt = NbtCompound::new();
        stats.write_nbt(&mut nbt);
        let saved = nbt.get_compound("Statistics").unwrap();
        assert_eq!(
            saved
                .get_compound("minecraft:custom")
                .unwrap()
                .get_int("minecraft:play_time"),
            Some(1200)
        );
        assert_eq!(
            saved
                .get_compound("minecraft:mined")
                .unwrap()
                .get_int("minecraft:stone"),
            Some(3)
        );
        assert_eq!(
            saved
                .get_compound("minecraft:killed_by")
                .unwrap()
                .get_int("minecraft:zombie"),
            Some(1)
        );

        let mut loaded = Statistics::default();
        loaded.read_nbt(&nbt);
        assert_eq!(loaded.stats, stats.stats);
    }

    #[test]
    fn adds_older_pumpkin_counts_to_the_vanilla_file() {
        let jump = CustomStatistic::Jump as i32;
        let mut saved = NbtCompound::new();
        saved.put_int(&format!("8:{jump}"), 7);
        let mut custom = NbtCompound::new();
        custom.put_int("minecraft:jump", 100);
        saved.put_compound("minecraft:custom", custom);
        let mut nbt = NbtCompound::new();
        nbt.put_compound("Statistics", saved);

        let mut stats = Statistics::default();
        stats.read_nbt(&nbt);
        assert_eq!(stats.get(StatisticCategory::Custom, jump), 107);
    }
}
