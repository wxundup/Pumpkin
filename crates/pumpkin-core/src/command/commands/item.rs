use std::sync::{Arc, Mutex};

use pumpkin_command::argument_types::FromStringReader;
use pumpkin_data::data_component_impl::{EquipmentSlot, Rarity};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::slot_ranges::{SLOT_RANGE_ALL_NAMES, get_slot_range};
use pumpkin_data::translation;
use pumpkin_inventory::Inventory;
use pumpkin_util::PermissionLvl;
use pumpkin_util::identifier::Identifier;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::TextComponent;
use pumpkin_util::text::color::NamedColor;
use pumpkin_util::text::hover::HoverEvent;

use crate::command::CommandSource;
use crate::command::argument_builder::{
    ArgumentBuilder, LiteralArgumentBuilder, RequiredArgumentBuilder, argument, command, literal,
};
use crate::command::argument_types::argument_type::{ArgumentType, JavaClientArgumentType};
use crate::command::argument_types::coordinates::block_pos::BlockPosArgumentType;
use crate::command::argument_types::core::integer::IntegerArgumentType;
use crate::command::argument_types::entity::EntityArgumentType;
use crate::command::argument_types::item::ItemStackArgumentType;
use crate::command::argument_types::item_predicate::ItemPredicateArgumentType;
use crate::command::context::command_context::CommandContext;
use crate::command::errors::command_syntax_error::CommandSyntaxError;
use crate::command::errors::error_types::CommandErrorType;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use crate::command::string_reader::StringReader;
use crate::command::suggestion::suggestions::{Suggestions, SuggestionsBuilder};
use crate::entity::EntityBase;
use crate::entity::mob::equipment::get_equipment_slot_for_item;

const DESCRIPTION: &str = "Modifies items in block or entity inventories.";
const PERMISSION: &str = "minecraft:command.item";

const ERROR_TARGET_NOT_A_CONTAINER: CommandErrorType<3> = CommandErrorType::new(
    translation::java::COMMANDS_ITEM_TARGET_NOT_A_CONTAINER,
    translation::java::COMMANDS_ITEM_TARGET_NOT_A_CONTAINER,
);
const ERROR_SOURCE_NOT_A_CONTAINER: CommandErrorType<3> = CommandErrorType::new(
    translation::java::COMMANDS_ITEM_SOURCE_NOT_A_CONTAINER,
    translation::java::COMMANDS_ITEM_SOURCE_NOT_A_CONTAINER,
);
const ERROR_TARGET_INAPPLICABLE_SLOT: CommandErrorType<1> = CommandErrorType::new(
    translation::java::COMMANDS_ITEM_TARGET_NO_SUCH_SLOT,
    translation::java::COMMANDS_ITEM_TARGET_NO_SUCH_SLOT,
);
const ERROR_SOURCE_INAPPLICABLE_SLOT: CommandErrorType<1> = CommandErrorType::new(
    translation::java::COMMANDS_ITEM_SOURCE_NO_SUCH_SLOT,
    translation::java::COMMANDS_ITEM_SOURCE_NO_SUCH_SLOT,
);
const ERROR_TARGET_NO_CHANGES: CommandErrorType<0> = CommandErrorType::new(
    translation::java::COMMANDS_ITEM_TARGET_FAILED,
    translation::java::COMMANDS_ITEM_TARGET_FAILED,
);
const ERROR_TARGET_NO_CHANGES_KNOWN_ITEM: CommandErrorType<1> = CommandErrorType::new(
    translation::java::COMMANDS_ITEM_TARGET_FAILED_KNOWN_ITEM,
    translation::java::COMMANDS_ITEM_TARGET_FAILED_KNOWN_ITEM,
);
const ERROR_STACK_TOO_BIG: CommandErrorType<2> = CommandErrorType::new(
    translation::java::ARGUMENTS_ITEM_OVERSTACKED,
    translation::java::ARGUMENTS_ITEM_OVERSTACKED,
);
const ERROR_NO_SUCH_ELEMENT: CommandErrorType<2> = CommandErrorType::new(
    translation::java::ARGUMENT_RESOURCE_OR_ID_NO_SUCH_ELEMENT,
    translation::java::ARGUMENT_RESOURCE_OR_ID_NO_SUCH_ELEMENT,
);

/// The slot range form of vanilla `SlotSourceArgument`.
#[derive(Clone)]
pub struct SlotSource {
    slots: &'static [usize],
    name: String,
}

pub struct SlotSourceArgumentType;

impl ArgumentType<CommandSource> for SlotSourceArgumentType {
    type Item = SlotSource;

    fn parse(&self, reader: &mut StringReader) -> Result<Self::Item, CommandSyntaxError> {
        let start = reader.cursor();
        reader.read_until_space();
        let name = &reader.string()[start..reader.cursor()];
        if let Some(slots) = get_slot_range(name) {
            return Ok(SlotSource {
                slots,
                name: name.to_string(),
            });
        }
        reader.set_cursor(start);
        let id = Identifier::from_reader(reader)?;
        Err(ERROR_NO_SUCH_ELEMENT.create(
            reader,
            TextComponent::text(id.to_string()),
            TextComponent::text("minecraft:slot_source"),
        ))
    }

    fn client_side_parser(&'_ self) -> JavaClientArgumentType {
        JavaClientArgumentType::SlotSource
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext,
        builder: SuggestionsBuilder,
    ) -> Suggestions {
        builder.filter_and_suggest(&SLOT_RANGE_ALL_NAMES).build()
    }
}

#[derive(Clone, Copy)]
enum Distributor {
    Replace,
    Fill,
    Override,
}

/// Vanilla `ItemProvider.of`, `ItemProvider.cycle` and `orElseProvide(ItemStack.EMPTY)`.
struct ItemProvider {
    items: Vec<ItemStack>,
    position: usize,
    distributor: Distributor,
}

impl ItemProvider {
    const fn has_next(&self) -> bool {
        match self.distributor {
            Distributor::Replace => self.position < self.items.len(),
            Distributor::Fill => !self.items.is_empty(),
            Distributor::Override => true,
        }
    }

    fn next(&mut self) -> ItemStack {
        let stack = match self.distributor {
            Distributor::Fill => self.items[self.position % self.items.len()].clone(),
            Distributor::Replace | Distributor::Override => self
                .items
                .get(self.position)
                .cloned()
                .unwrap_or_else(|| ItemStack::EMPTY.clone()),
        };
        self.position += 1;
        stack
    }
}

/// Vanilla `SlotAccess`, as returned by `SlotProvider.getSlot`.
enum SlotAccess {
    Container {
        inventory: Arc<dyn Inventory>,
        slot: usize,
        held: bool,
    },
    Equipment {
        entity: Arc<dyn EntityBase>,
        slot: EquipmentSlot,
    },
    ItemEntity(Arc<dyn EntityBase>),
    Cursor(Arc<Mutex<ItemStack>>),
}

impl SlotAccess {
    fn get(&self) -> ItemStack {
        match self {
            Self::Container {
                inventory, slot, ..
            } => inventory.get_stack(*slot),
            Self::Equipment { entity, slot } => entity.get_living_entity().map_or_else(
                || ItemStack::EMPTY.clone(),
                |living| {
                    living
                        .entity_equipment
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get(slot)
                },
            ),
            Self::ItemEntity(entity) => entity.get_item_entity().map_or_else(
                || ItemStack::EMPTY.clone(),
                |item| {
                    item.get_item_stack()
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone()
                },
            ),
            Self::Cursor(cursor) => cursor
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        }
    }

    fn set(&self, stack: ItemStack, changes: &mut Vec<(EquipmentSlot, ItemStack)>) -> bool {
        match self {
            Self::Container {
                inventory,
                slot,
                held,
            } => {
                if *held {
                    changes.push((EquipmentSlot::MAIN_HAND, stack.clone()));
                }
                inventory.set_stack(*slot, stack);
            }
            Self::Equipment { entity, slot } => {
                let Some(living) = entity.get_living_entity() else {
                    return false;
                };
                let checked = !matches!(
                    slot,
                    EquipmentSlot::Head(_) | EquipmentSlot::MainHand(_) | EquipmentSlot::OffHand(_)
                );
                if checked && !stack.is_empty() && get_equipment_slot_for_item(&stack) != *slot {
                    return false;
                }
                changes.push((slot.clone(), stack.clone()));
                living
                    .entity_equipment
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .put(slot, stack);
            }
            Self::ItemEntity(entity) => {
                let Some(item) = entity.get_item_entity() else {
                    return false;
                };
                *item
                    .get_item_stack()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = stack;
                item.on_count_changed();
            }
            Self::Cursor(cursor) => {
                *cursor
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = stack;
            }
        }
        true
    }
}

/// Vanilla `LivingEntity.getEquipmentSlot(int)`.
const fn equipment_slot(slot: usize) -> Option<EquipmentSlot> {
    Some(match slot {
        98 => EquipmentSlot::MAIN_HAND,
        99 => EquipmentSlot::OFF_HAND,
        100 => EquipmentSlot::FEET,
        101 => EquipmentSlot::LEGS,
        102 => EquipmentSlot::CHEST,
        103 => EquipmentSlot::HEAD,
        105 => EquipmentSlot::BODY,
        106 => EquipmentSlot::SADDLE,
        _ => return None,
    })
}

fn container_slot(inventory: &Arc<dyn Inventory>, slot: usize) -> Option<SlotAccess> {
    (slot < inventory.size()).then(|| SlotAccess::Container {
        inventory: inventory.clone(),
        slot,
        held: false,
    })
}

/// The `getSlot` overrides of vanilla `Player`, `LivingEntity` and `ItemEntity`.
fn entity_slot(entity: &Arc<dyn EntityBase>, slot: usize) -> Option<SlotAccess> {
    if let Some(player) = entity.get_player() {
        if slot == 499 {
            let handler = player
                .current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let cursor = handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_behaviour()
                .cursor_stack
                .clone();
            return Some(SlotAccess::Cursor(cursor));
        }
        let inventory = player.inventory();
        let selected = inventory.get_selected_slot() as usize;
        if slot < pumpkin_inventory::player::player_inventory::PlayerInventory::MAIN_SIZE {
            return Some(SlotAccess::Container {
                inventory: inventory.clone(),
                slot,
                held: slot == selected,
            });
        }
        if let Some(ender_slot) = slot.checked_sub(200)
            && ender_slot < player.ender_chest_inventory.size()
        {
            return Some(SlotAccess::Container {
                inventory: player.ender_chest_inventory.clone(),
                slot: ender_slot,
                held: false,
            });
        }
        if slot == 98 {
            return Some(SlotAccess::Container {
                inventory: inventory.clone(),
                slot: selected,
                held: true,
            });
        }
    }
    if entity.get_living_entity().is_some() {
        return equipment_slot(slot).map(|slot| SlotAccess::Equipment {
            entity: entity.clone(),
            slot,
        });
    }
    (slot == 0 && entity.get_item_entity().is_some())
        .then(|| SlotAccess::ItemEntity(entity.clone()))
}

fn entity_slots(entity: &Arc<dyn EntityBase>, slots: &[usize]) -> Vec<SlotAccess> {
    slots
        .iter()
        .filter_map(|&slot| entity_slot(entity, slot))
        .collect()
}

fn container_slots(inventory: &Arc<dyn Inventory>, slots: &[usize]) -> Vec<SlotAccess> {
    slots
        .iter()
        .filter_map(|&slot| container_slot(inventory, slot))
        .collect()
}

/// Vanilla `BlockItemAccessor.getContainer`.
fn container(
    context: &CommandContext,
    pos: &BlockPos,
    error: &'static CommandErrorType<3>,
) -> Result<Arc<dyn Inventory>, CommandSyntaxError> {
    context
        .source
        .world()
        .get_block_entity(pos)
        .and_then(crate::block::entities::BlockEntity::get_inventory)
        .ok_or_else(|| {
            error.create_without_context(
                TextComponent::text(pos.0.x.to_string()),
                TextComponent::text(pos.0.y.to_string()),
                TextComponent::text(pos.0.z.to_string()),
            )
        })
}

#[derive(Clone, Copy)]
pub enum Kind {
    Entity,
    Block,
}

enum Accessor {
    Block(BlockPos),
    Entities(Vec<Arc<dyn EntityBase>>),
}

impl Accessor {
    fn access(context: &CommandContext, kind: Kind, arg: &str) -> Result<Self, CommandSyntaxError> {
        Ok(match kind {
            Kind::Entity => Self::Entities(EntityArgumentType::get_entities(context, arg)?),
            Kind::Block => Self::Block(BlockPosArgumentType::get_loaded_block_pos(context, arg)?),
        })
    }
}

/// Vanilla `ItemCommands.getItems` without a modifier.
fn get_items(
    context: &CommandContext,
    accessor: &Accessor,
    source: &SlotSource,
) -> Result<Vec<ItemStack>, CommandSyntaxError> {
    let slots = match accessor {
        Accessor::Block(pos) => container_slots(
            &container(context, pos, &ERROR_SOURCE_NOT_A_CONTAINER)?,
            source.slots,
        ),
        Accessor::Entities(entities) => entities
            .iter()
            .flat_map(|entity| entity_slots(entity, source.slots))
            .collect(),
    };
    if slots.is_empty() {
        return Err(ERROR_SOURCE_INAPPLICABLE_SLOT
            .create_without_context(TextComponent::text(source.name.clone())));
    }
    Ok(slots.iter().map(SlotAccess::get).collect())
}

/// Vanilla `ItemAccessor.getSlots` as used by `execute if items` and `execute if slots`.
fn condition_slots(
    context: &CommandContext,
    kind: Kind,
) -> Result<Vec<SlotAccess>, CommandSyntaxError> {
    let source = context.get_argument::<SlotSource>("slots")?;
    Ok(match Accessor::access(context, kind, "source")? {
        Accessor::Block(pos) => container_slots(
            &container(context, &pos, &ERROR_SOURCE_NOT_A_CONTAINER)?,
            source.slots,
        ),
        Accessor::Entities(entities) => entities
            .iter()
            .flat_map(|entity| entity_slots(entity, source.slots))
            .collect(),
    })
}

/// Vanilla `ExecuteCommand.countItems`.
pub fn count_items(context: &CommandContext, kind: Kind) -> Result<i32, CommandSyntaxError> {
    let predicate = ItemPredicateArgumentType::get(context, "item_predicate")?;
    Ok(condition_slots(context, kind)?
        .iter()
        .map(SlotAccess::get)
        .filter(|stack| predicate.test(stack))
        .map(|stack| i32::from(stack.item_count))
        .sum())
}

/// Vanilla `ExecuteCommand.countSlots`.
pub fn count_slots(context: &CommandContext, kind: Kind) -> Result<i32, CommandSyntaxError> {
    Ok(condition_slots(context, kind)?.len() as i32)
}

/// Vanilla `SlotCollection.replaceSlotItems` with a tracking `SlotSelector.ANY_SLOT`.
fn replace_slot_items(
    slots: &[SlotAccess],
    items: &mut ItemProvider,
    selected: &mut usize,
    changes: &mut Vec<(EquipmentSlot, ItemStack)>,
) -> i32 {
    let mut count = 0;
    for slot in slots {
        if !items.has_next() {
            break;
        }
        *selected += 1;
        if slot.set(items.next(), changes) {
            count += 1;
        }
    }
    count
}

/// Vanilla `ItemStack.getDisplayName`.
fn item_display_name(stack: &ItemStack) -> TextComponent {
    let name = stack.get_custom_name().map_or_else(
        || stack.item.translated_name(),
        |custom| TextComponent::text("").add_child(custom.clone()).italic(),
    );
    let name = name.wrap_in_square_brackets();
    if stack.is_empty() {
        return name;
    }
    let color = match stack.get_rarity() {
        Rarity::Common => NamedColor::White,
        Rarity::Uncommon => NamedColor::Yellow,
        Rarity::Rare => NamedColor::Aqua,
        Rarity::Epic => NamedColor::LightPurple,
    };
    name.color_named(color).hover_event(HoverEvent::ShowItem {
        id: stack.item.registry_key.to_string().into(),
        count: Some(i32::from(stack.item_count)),
        components: None,
    })
}

/// Vanilla `ItemCommands.setItems` and the accessors' `getReplaceSuccess`.
fn set_items(
    context: &CommandContext,
    accessor: &Accessor,
    target: &SlotSource,
    mut items: ItemProvider,
    known_item: Option<&ItemStack>,
) -> Result<i32, CommandSyntaxError> {
    let mut selected = 0;
    let mut total = 0;
    let mut changed_targets: usize = 0;
    let mut only_changed = None;
    let mut track = |entity: Option<&Arc<dyn EntityBase>>, count: i32| {
        total += count;
        if count != 0 {
            changed_targets += 1;
            only_changed = if changed_targets == 1 {
                entity.cloned()
            } else {
                None
            };
        }
    };
    match accessor {
        Accessor::Block(pos) => {
            let slots = container_slots(
                &container(context, pos, &ERROR_TARGET_NOT_A_CONTAINER)?,
                target.slots,
            );
            items.position = 0;
            let count = replace_slot_items(&slots, &mut items, &mut selected, &mut Vec::new());
            track(None, count);
        }
        Accessor::Entities(entities) => {
            for entity in entities {
                let slots = entity_slots(entity, target.slots);
                items.position = 0;
                let mut changes = Vec::new();
                let count = replace_slot_items(&slots, &mut items, &mut selected, &mut changes);
                if let Some(living) = entity.get_living_entity() {
                    living.send_equipment_changes(&changes);
                }
                if count > 0
                    && let Some(player) = entity.get_player()
                {
                    player.sync_inventory_to_client();
                }
                track(Some(entity), count);
            }
        }
    }
    if selected == 0 {
        return Err(ERROR_TARGET_INAPPLICABLE_SLOT
            .create_without_context(TextComponent::text(target.name.clone())));
    }
    if changed_targets == 0 {
        return Err(known_item.map_or_else(
            || ERROR_TARGET_NO_CHANGES.create_without_context(),
            |item| {
                ERROR_TARGET_NO_CHANGES_KNOWN_ITEM.create_without_context(TextComponent::text(
                    format!("{} minecraft:{}", item.item_count, item.item.registry_key),
                ))
            },
        ));
    }
    let message = replace_success_message(
        accessor,
        total,
        changed_targets,
        only_changed,
        known_item.map(item_display_name),
    );
    context.source.send_feedback(message, true);
    Ok(total)
}

fn replace_success_message(
    accessor: &Accessor,
    total: i32,
    changed_targets: usize,
    only_changed: Option<Arc<dyn EntityBase>>,
    known: Option<TextComponent>,
) -> TextComponent {
    match (accessor, only_changed) {
        (Accessor::Block(pos), _) => {
            let key = if known.is_some() {
                translation::java::COMMANDS_ITEM_BLOCK_REPLACE_SUCCESS_KNOWN_ITEM
            } else {
                translation::java::COMMANDS_ITEM_BLOCK_REPLACE_SUCCESS
            };
            let args = [
                TextComponent::text(total.to_string()),
                TextComponent::text(pos.0.x.to_string()),
                TextComponent::text(pos.0.y.to_string()),
                TextComponent::text(pos.0.z.to_string()),
            ]
            .into_iter()
            .chain(known)
            .collect::<Vec<_>>();
            TextComponent::translate_cross(key, key, args)
        }
        (Accessor::Entities(_), Some(entity)) => {
            let key = if known.is_some() {
                translation::java::COMMANDS_ITEM_ENTITY_REPLACE_SUCCESS_SINGLE_KNOWN_ITEM
            } else {
                translation::java::COMMANDS_ITEM_ENTITY_REPLACE_SUCCESS_SINGLE
            };
            let args = [
                TextComponent::text(total.to_string()),
                entity.get_display_name(),
            ]
            .into_iter()
            .chain(known)
            .collect::<Vec<_>>();
            TextComponent::translate_cross(key, key, args)
        }
        (Accessor::Entities(_), None) => {
            let key = if known.is_some() {
                translation::java::COMMANDS_ITEM_ENTITY_REPLACE_SUCCESS_MULTIPLE_KNOWN_ITEM
            } else {
                translation::java::COMMANDS_ITEM_ENTITY_REPLACE_SUCCESS_MULTIPLE
            };
            let args = std::iter::once(TextComponent::text(changed_targets.to_string()))
                .chain(known)
                .collect::<Vec<_>>();
            TextComponent::translate_cross(key, key, args)
        }
    }
}

struct WithExecutor {
    target: Kind,
    distributor: Distributor,
    has_count: bool,
}

impl CommandExecutor for WithExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let accessor = Accessor::access(context, self.target, "target")?;
        let slots = context.get_argument::<SlotSource>("slots")?.clone();
        let mut item = ItemStackArgumentType::get(context, "item")?;
        let count = if self.has_count {
            IntegerArgumentType::get(context, "count")?
        } else {
            1
        };
        let max_stack_size = i32::from(item.get_max_stack_size());
        if count > max_stack_size {
            return Err(ERROR_STACK_TOO_BIG.create_without_context(
                TextComponent::text(format!("minecraft:{}", item.item.registry_key)),
                TextComponent::text(max_stack_size.to_string()),
            ));
        }
        item.item_count = count as u8;
        let items = ItemProvider {
            items: vec![item.clone()],
            position: 0,
            distributor: self.distributor,
        };
        set_items(context, &accessor, &slots, items, Some(&item))
    }
}

struct FromExecutor {
    target: Kind,
    source: Kind,
    distributor: Distributor,
}

impl CommandExecutor for FromExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let accessor = Accessor::access(context, self.target, "target")?;
        let slots = context.get_argument::<SlotSource>("slots")?.clone();
        let source = Accessor::access(context, self.source, "source")?;
        let source_slots = context.get_argument::<SlotSource>("sourceSlots")?;
        let items = ItemProvider {
            items: get_items(context, &source, source_slots)?,
            position: 0,
            distributor: self.distributor,
        };
        set_items(context, &accessor, &slots, items, None)
    }
}

const KINDS: [Kind; 2] = [Kind::Entity, Kind::Block];

/// Vanilla `ArgProvider.wrap` for `EntityItemAccessor` and `BlockItemAccessor`.
pub fn wrap(
    kind: Kind,
    arg: &'static str,
    child: RequiredArgumentBuilder,
) -> LiteralArgumentBuilder {
    match kind {
        Kind::Entity => {
            literal("entity").then(argument(arg, EntityArgumentType::Entities).then(child))
        }
        Kind::Block => literal("block").then(argument(arg, BlockPosArgumentType).then(child)),
    }
}

fn set_items_node(target: Kind, distributor: Distributor) -> LiteralArgumentBuilder {
    let mut from = literal("from");
    for source in KINDS {
        from = from.then(wrap(
            source,
            "source",
            argument("sourceSlots", SlotSourceArgumentType).executes(FromExecutor {
                target,
                source,
                distributor,
            }),
        ));
    }
    let slots = argument("slots", SlotSourceArgumentType).then(from).then(
        literal("with").then(
            argument("item", ItemStackArgumentType)
                .executes(WithExecutor {
                    target,
                    distributor,
                    has_count: false,
                })
                .then(
                    argument("count", IntegerArgumentType::new(1, 99)).executes(WithExecutor {
                        target,
                        distributor,
                        has_count: true,
                    }),
                ),
        ),
    );
    wrap(target, "target", slots)
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Two),
    ));

    let mut root = command("item", DESCRIPTION).requires(PERMISSION);
    for (name, distributor) in [
        ("replace", Distributor::Replace),
        ("fill", Distributor::Fill),
        ("override", Distributor::Override),
    ] {
        let mut node = literal(name);
        for target in KINDS {
            node = node.then(set_items_node(target, distributor));
        }
        root = root.then(node);
    }
    dispatcher.register(root);
}
