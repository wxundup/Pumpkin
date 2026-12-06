use std::borrow::Cow;

use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::{
    DataComponentImpl, InstrumentImpl, MAX_ENCHANTMENT_LEVEL, MapIdImpl,
    OminousBottleAmplifierImpl, PotionContentsImpl, read_data,
};
use pumpkin_data::instrument::Instrument;
use pumpkin_data::map_decoration::MapDecorationType;
use pumpkin_data::potion::Potion;
use pumpkin_data::structures::StructureKeys;
use pumpkin_data::tag::{RegistryKey, get_tag_values};
use pumpkin_data::{Enchantment, item::Item, item_stack::ItemStack};
use pumpkin_util::loot_table::parser::{parse_functions, provider};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::random::RandomImpl;
use serde_json::Value;

use super::super::predicates::{item_matches, json_to_nbt};
use super::{Condition, Generator, Stack};
use crate::enchantment::EnchantmentHelper;
use crate::world::map::{MAX_SCALE, create_exploration_map};

/// Vanilla `ExplorationMapFunction.DEFAULT_ZOOM`.
const DEFAULT_ZOOM: i8 = 2;
/// Vanilla `ExplorationMapFunction.DEFAULT_SEARCH_RADIUS`.
const DEFAULT_SEARCH_RADIUS: i32 = 50;

impl Stack {
    fn with_item_stack<R>(&mut self, update: impl FnOnce(&mut ItemStack) -> R) -> R {
        let count = self.count.clamp(0, i32::from(u8::MAX)) as u8;
        let mut stack =
            ItemStack::new_with_component(count, self.item, std::mem::take(&mut self.patch));
        let result = update(&mut stack);
        if stack.item_count != count {
            self.count = i32::from(stack.item_count);
        }
        self.item = stack.item;
        self.patch = stack.patch;
        result
    }

    fn set_component(
        &mut self,
        component: DataComponent,
        value: Option<Box<dyn DataComponentImpl>>,
    ) {
        if let Some(entry) = self.patch.iter_mut().find(|(id, _)| *id == component) {
            entry.1 = value;
        } else {
            self.patch.push((component, value));
        }
    }
}

fn holder_set(value: &Value, registry: RegistryKey) -> Vec<&str> {
    if let Some(tag) = value.as_str().and_then(|value| value.strip_prefix('#')) {
        return get_tag_values(registry, tag).unwrap_or_default().to_vec();
    }
    value
        .as_array()
        .map_or_else(|| std::slice::from_ref(value), Vec::as_slice)
        .iter()
        .filter_map(Value::as_str)
        .collect()
}

fn enchantment_options(options: Option<&Value>) -> Vec<&'static Enchantment> {
    options.map_or_else(
        || Enchantment::all().copied().collect(),
        |options| {
            holder_set(options, RegistryKey::Enchantment)
                .into_iter()
                .filter_map(Enchantment::from_name)
                .collect()
        },
    )
}

impl Generator<'_, '_> {
    pub(super) fn modifier(&mut self, modifier: &str, stack: &mut Stack) {
        let Ok(modifier) = serde_json::from_str::<Value>(modifier) else {
            return;
        };
        let kind = modifier
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind.strip_prefix("minecraft:").unwrap_or(kind) {
            "set_enchantments" => self.set_enchantments(&modifier, stack),
            "enchant_randomly" => self.enchant_randomly(&modifier, stack),
            "enchant_with_levels" => self.enchant_with_levels(&modifier, stack),
            "set_potion" => set_potion(&modifier, stack),
            "set_damage" => self.set_damage(&modifier, stack),
            "set_components" => set_components(&modifier, stack),
            "set_name" => set_name(&modifier, stack),
            "set_ominous_bottle_amplifier" => self.set_ominous_bottle_amplifier(&modifier, stack),
            "set_instrument" => self.set_instrument(&modifier, stack),
            "filtered" => self.filtered(&modifier, stack),
            "exploration_map" => self.exploration_map(&modifier, stack),
            "discard" => {
                *stack = Stack {
                    item: &Item::AIR,
                    count: 0,
                    patch: Vec::new(),
                };
            }
            _ => {}
        }
    }

    /// Vanilla `SetEnchantmentsFunction.run`.
    fn set_enchantments(&mut self, modifier: &Value, stack: &mut Stack) {
        if stack.item == &Item::BOOK {
            stack.item = &Item::ENCHANTED_BOOK;
        }
        let add = modifier
            .get("add")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let levels: Vec<_> = modifier
            .get("enchantments")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(name, level)| Some((Enchantment::from_name(name)?, provider(level)?)))
            .collect();
        stack.with_item_stack(|item| {
            item.update_enchantments(|enchantments| {
                for (enchantment, level) in levels {
                    let index = enchantments
                        .iter()
                        .position(|(existing, _)| *existing == enchantment);
                    let base = match index {
                        Some(index) if add => enchantments[index].1,
                        _ => 0,
                    };
                    let level = base
                        .saturating_add(self.number_int(level))
                        .clamp(0, MAX_ENCHANTMENT_LEVEL);
                    match (index, level) {
                        (Some(index), 0) => {
                            enchantments.remove(index);
                        }
                        (Some(index), level) => enchantments[index].1 = level,
                        (None, 0) => {}
                        (None, level) => enchantments.push((enchantment, level)),
                    }
                }
            });
        });
    }

    /// Vanilla `EnchantRandomlyFunction.run`.
    fn enchant_randomly(&mut self, modifier: &Value, stack: &mut Stack) {
        let is_book = stack.item == &Item::BOOK;
        let check_compatibility = !is_book
            && modifier
                .get("only_compatible")
                .and_then(Value::as_bool)
                .unwrap_or(true);
        let compatible: Vec<_> = enchantment_options(modifier.get("options"))
            .into_iter()
            .filter(|enchantment| !check_compatibility || enchantment.can_enchant(stack.item))
            .collect();
        if compatible.is_empty() {
            tracing::warn!(
                "Couldn't find a compatible enchantment for {}",
                stack.item.registry_key
            );
            return;
        }
        let enchantment = compatible[self.rng.next_bounded_i32(compatible.len() as i32) as usize];
        let level = self.between(1, enchantment.max_level);
        if is_book {
            *stack = Stack {
                item: &Item::ENCHANTED_BOOK,
                count: 1,
                patch: Vec::new(),
            };
        }
        stack.with_item_stack(|item| item.enchant(enchantment, level));
    }

    /// Vanilla `EnchantWithLevelsFunction.run`.
    fn enchant_with_levels(&mut self, modifier: &Value, stack: &mut Stack) {
        let Some(levels) = modifier.get("levels").and_then(provider) else {
            return;
        };
        let cost = self.number_int(levels);
        let options = enchantment_options(modifier.get("options"));
        if stack.item == &Item::BOOK {
            stack.count = 1;
        }
        stack.with_item_stack(|item| {
            EnchantmentHelper::enchant_item(&mut self.rng, item, cost, options);
        });
    }

    /// Vanilla `SetItemDamageFunction.run`.
    fn set_damage(&mut self, modifier: &Value, stack: &mut Stack) {
        let Some(damage) = modifier.get("damage").and_then(provider) else {
            return;
        };
        let add = modifier
            .get("add")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        stack.with_item_stack(|item| {
            let Some(max_damage) = item.get_max_damage().filter(|_| {
                !item.is_unbreakable() && item.has_data_component(DataComponent::Damage)
            }) else {
                tracing::warn!(
                    "Couldn't set damage of loot item {}",
                    item.item.registry_key
                );
                return;
            };
            let base = if add {
                1.0 - item.get_damage() as f32 / max_damage as f32
            } else {
                0.0
            };
            let percent = 1.0 - (self.number_float(damage) + base).clamp(0.0, 1.0);
            item.set_damage(((percent * max_damage as f32).floor() as i32).clamp(0, max_damage));
        });
    }

    /// Vanilla `SetOminousBottleAmplifierFunction.run`.
    fn set_ominous_bottle_amplifier(&mut self, modifier: &Value, stack: &mut Stack) {
        let Some(amplifier) = modifier.get("amplifier").and_then(provider) else {
            return;
        };
        let amplifier = self.number_int(amplifier).clamp(
            OminousBottleAmplifierImpl::MIN_AMPLIFIER,
            OminousBottleAmplifierImpl::MAX_AMPLIFIER,
        );
        stack.with_item_stack(|item| {
            item.set_data_component(OminousBottleAmplifierImpl { amplifier });
        });
    }

    /// Vanilla `SetInstrumentFunction.run`.
    fn set_instrument(&mut self, modifier: &Value, stack: &mut Stack) {
        let Some(options) = modifier.get("options") else {
            return;
        };
        let options = holder_set(options, RegistryKey::Instrument);
        if options.is_empty() {
            return;
        }
        let name = options[self.rng.next_bounded_i32(options.len() as i32) as usize];
        if let Some(instrument) = Instrument::from_name(name) {
            stack.with_item_stack(|item| {
                item.set_data_component(InstrumentImpl {
                    instrument: Cow::Borrowed(instrument.asset_id()),
                });
            });
        }
    }

    /// Vanilla `ExplorationMapFunction.run`, without `renderBiomePreviewMap` and without
    /// `skip_existing_chunks`, since Pumpkin doesn't track structure references.
    fn exploration_map(&self, modifier: &Value, stack: &mut Stack) {
        if stack.count <= 0 || stack.item == &Item::AIR {
            return;
        }
        let (Some(world), Some(origin)) = (self.params.world, self.params.position) else {
            return;
        };
        let Some(destination) = modifier.get("destination") else {
            return;
        };
        let Some(decoration) = modifier
            .get("decoration")
            .and_then(Value::as_str)
            .map_or(Some(&MapDecorationType::MANSION), |name| {
                MapDecorationType::from_name(name.strip_prefix("minecraft:").unwrap_or(name))
            })
        else {
            return;
        };
        let zoom = modifier
            .get("zoom")
            .and_then(Value::as_i64)
            .map_or(DEFAULT_ZOOM, |zoom| {
                zoom.clamp(0, i64::from(MAX_SCALE)) as i8
            });
        let search_radius = modifier
            .get("search_radius")
            .and_then(Value::as_i64)
            .and_then(|radius| i32::try_from(radius).ok())
            .unwrap_or(DEFAULT_SEARCH_RADIUS);
        let wanted: Vec<_> = holder_set(destination, RegistryKey::WorldgenStructure)
            .into_iter()
            .filter_map(StructureKeys::from_name)
            .collect();

        // Stronghold rings still being computed count as a miss.
        let Ok(Some((target, _))) =
            world.find_nearest_map_structure(&wanted, BlockPos::floored_v(origin), search_radius)
        else {
            return;
        };
        let Some(server) = world.server.upgrade() else {
            return;
        };
        let map_id = create_exploration_map(
            &server,
            world.dimension.clone(),
            target,
            zoom,
            decoration.id as i32,
        );
        stack.set_component(
            DataComponent::MapId,
            Some(MapIdImpl { id: map_id }.to_dyn()),
        );
    }

    /// Vanilla `FilteredFunction.run`.
    fn filtered(&mut self, modifier: &Value, stack: &mut Stack) {
        let Some(filter) = modifier.get("item_filter") else {
            return;
        };
        let branch = if stack.with_item_stack(|item| item_matches(item, filter)) {
            "on_pass"
        } else {
            "on_fail"
        };
        let Some(functions) = modifier.get(branch) else {
            return;
        };
        for function in parse_functions(functions) {
            self.apply(
                &function.kind,
                Condition::Dynamic(&function.condition),
                function.enchantment.as_deref(),
                stack,
            );
        }
    }
}

/// Vanilla `SetPotionFunction.run`.
fn set_potion(modifier: &Value, stack: &mut Stack) {
    let Some(potion) = modifier
        .get("id")
        .and_then(Value::as_str)
        .and_then(|id| Potion::from_name(id.strip_prefix("minecraft:").unwrap_or(id)))
    else {
        return;
    };
    stack.with_item_stack(|item| {
        let mut contents = item
            .get_data_component::<PotionContentsImpl>()
            .cloned()
            .unwrap_or(PotionContentsImpl {
                potion_id: None,
                custom_color: None,
                custom_effects: Vec::new(),
                custom_name: None,
            });
        contents.potion_id = Some(i32::from(potion.id));
        item.set_data_component(contents);
    });
}

/// Vanilla `SetComponentsFunction.run`.
fn set_components(modifier: &Value, stack: &mut Stack) {
    let Some(components) = modifier.get("components").and_then(Value::as_object) else {
        return;
    };
    for (name, value) in components {
        let removed = name.strip_prefix('!');
        let Some(component) = DataComponent::try_from_name(removed.unwrap_or(name)) else {
            continue;
        };
        if removed.is_some() {
            stack.set_component(component, None);
        } else if let Some(value) = json_to_nbt(value).and_then(|tag| read_data(component, &tag)) {
            stack.set_component(component, Some(value));
        }
    }
}

/// Vanilla `SetNameFunction.run`, without resolving `entity` text such as selectors.
fn set_name(modifier: &Value, stack: &mut Stack) {
    let Some(name) = modifier.get("name") else {
        return;
    };
    let component = match modifier.get("target").and_then(Value::as_str) {
        Some("item_name") => DataComponent::ItemName,
        _ => DataComponent::CustomName,
    };
    let Some(name) = json_to_nbt(name).and_then(|tag| read_data(component, &tag)) else {
        return;
    };
    stack.set_component(component, Some(name));
}
