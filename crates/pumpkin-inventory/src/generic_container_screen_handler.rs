//! Generic container screen handler.
//!
//! This module provides a generic screen handler for simple containers like:
//! - Chests (single, double, ender chest)
//! - Hoppers
//! - Dispensers/Droppers
//! - Barrels
//!
//! These containers have a simple grid layout with no special behaviors
//! (no smelting, no crafting, just item storage).

use std::{any::Any, sync::Arc};

use crate::inventory::Inventory;
use pumpkin_data::{item_stack::ItemStack, screen::WindowType};

use crate::{
    player::player_inventory::PlayerInventory,
    screen_handler::{InventoryPlayer, ScreenHandler, ScreenHandlerBehaviour, ScreenProperty},
    slot::{ArmorSlot, NormalSlot, Slot},
    window_property::PropertyDelegate,
};

/// Creates a generic 9x3 container (single chest).
///
/// Used for single chests, ender chests, and similar containers.
pub fn create_generic_9x3(
    sync_id: u8,
    player_inventory: &Arc<PlayerInventory>,
    inventory: Arc<dyn Inventory>,
    player: &dyn InventoryPlayer,
) -> GenericContainerScreenHandler {
    GenericContainerScreenHandler::new(
        WindowType::Generic9x3,
        sync_id,
        player_inventory,
        inventory,
        3,
        9,
        player.is_spectator(),
    )
}

pub fn create_jukebox(
    sync_id: u8,
    player_inventory: &Arc<PlayerInventory>,
    inventory: Arc<dyn Inventory>,
    player: &dyn InventoryPlayer,
    jukebox_data: Arc<dyn PropertyDelegate>,
) -> GenericContainerScreenHandler {
    let mut handler = GenericContainerScreenHandler::new(
        WindowType::Jukebox,
        sync_id,
        player_inventory,
        inventory,
        3,
        9,
        player.is_spectator(),
    );
    handler.add_property(ScreenProperty::new(jukebox_data, 0));
    handler
}

/// Creates a generic 9x6 container (double chest).
///
/// Used for double chests and similar large containers.
pub fn create_generic_9x6(
    sync_id: u8,
    player_inventory: &Arc<PlayerInventory>,
    inventory: Arc<dyn Inventory>,
    player: &dyn InventoryPlayer,
) -> GenericContainerScreenHandler {
    GenericContainerScreenHandler::new(
        WindowType::Generic9x6,
        sync_id,
        player_inventory,
        inventory,
        6,
        9,
        player.is_spectator(),
    )
}

/// Creates a generic 3x3 container.
///
/// Used for dispensers, droppers, and similar containers.
pub fn create_generic_3x3(
    sync_id: u8,
    player_inventory: &Arc<PlayerInventory>,
    inventory: Arc<dyn Inventory>,
    player: &dyn InventoryPlayer,
) -> GenericContainerScreenHandler {
    GenericContainerScreenHandler::new(
        WindowType::Generic3x3,
        sync_id,
        player_inventory,
        inventory,
        3,
        3,
        player.is_spectator(),
    )
}

/// Creates a hopper container (5 slots).
///
/// Hoppers have a single row of 5 slots.
pub fn create_hopper(
    sync_id: u8,
    player_inventory: &Arc<PlayerInventory>,
    inventory: Arc<dyn Inventory>,
    player: &dyn InventoryPlayer,
) -> GenericContainerScreenHandler {
    GenericContainerScreenHandler::new(
        WindowType::Hopper,
        sync_id,
        player_inventory,
        inventory,
        1,
        5,
        player.is_spectator(),
    )
}

/// Generic container screen handler.
///
/// Handles simple grid-based containers without special behaviors.
/// The container grid is followed by the player's inventory (27 slots + 9 hotbar).
pub struct GenericContainerScreenHandler {
    /// The container's inventory.
    pub inventory: Arc<dyn Inventory>,
    /// Number of rows in the container grid.
    pub rows: u8,
    /// Number of columns in the container grid.
    pub columns: u8,
    /// Whether the opener is in spectator mode.
    pub is_spectator: bool,
    viewer_registered: bool,
    storage_save: Option<Box<dyn FnOnce() + Send + Sync>>,
    /// Core screen handler behavior (slots, sync ID, listeners).
    behaviour: ScreenHandlerBehaviour,
}

impl GenericContainerScreenHandler {
    pub fn player_storage(
        sync_id: u8,
        viewer: &Arc<PlayerInventory>,
        target: Arc<PlayerInventory>,
        spectator: bool,
    ) -> Self {
        Self::new(
            WindowType::Generic9x6,
            sync_id,
            viewer,
            target,
            6,
            9,
            spectator,
        )
    }

    /// Creates a new generic container screen handler.
    ///
    /// # Arguments
    /// - `screen_type` - The window type for this container
    /// - `sync_id` - The sync ID for client-server matching
    /// - `player_inventory` - The player's inventory
    /// - `inventory` - The container's inventory
    /// - `rows` - Number of rows in the container
    /// - `columns` - Number of columns in the container
    /// - `is_spectator` - Whether the opener is a spectator
    fn new(
        screen_type: WindowType,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        inventory: Arc<dyn Inventory>,
        rows: u8,
        columns: u8,
        is_spectator: bool,
    ) -> Self {
        let mut handler = Self {
            inventory,
            rows,
            columns,
            is_spectator,
            viewer_registered: !is_spectator,
            storage_save: None,
            behaviour: ScreenHandlerBehaviour::new(sync_id, Some(screen_type)),
        };

        if !is_spectator {
            handler.inventory.on_open();
        }

        if screen_type == WindowType::Generic9x6
            && handler.inventory.as_any().is::<PlayerInventory>()
        {
            handler.add_player_slots(&handler.inventory.clone());
            for (offset, slot) in
                crate::player::player_screen_handler::PlayerScreenHandler::EQUIPMENT_SLOT_ORDER
                    .into_iter()
                    .enumerate()
            {
                handler.add_slot(Arc::new(ArmorSlot::new(
                    handler.inventory.clone(),
                    39 - offset,
                    slot,
                )));
            }
            handler.add_slot(Arc::new(NormalSlot::new(
                handler.inventory.clone(),
                PlayerInventory::OFF_HAND_SLOT,
            )));
            let padding = Arc::new(crate::inventory::SimpleInventory::new(13));
            for index in 0..13 {
                let icon = if index == 12 {
                    &pumpkin_data::item::Item::ENDER_CHEST
                } else {
                    &pumpkin_data::item::Item::GRAY_STAINED_GLASS_PANE
                };
                padding.set_stack(index, ItemStack::new(1, icon));
                handler.add_slot(Arc::new(StoragePadding(NormalSlot::new(
                    padding.clone(),
                    index,
                ))));
            }
        } else {
            handler.add_inventory_slots();
        }
        let player_inventory: Arc<dyn Inventory> = player_inventory.clone();
        handler.add_player_slots(&player_inventory);

        handler
    }

    pub fn save_storage_on_close(&mut self, save: impl FnOnce() + Send + Sync + 'static) {
        self.storage_save = Some(Box::new(save));
    }

    /// Adds slots for the container's inventory grid.
    fn add_inventory_slots(&mut self) {
        for i in 0..self.rows {
            for j in 0..self.columns {
                self.add_slot(Arc::new(NormalSlot::new(
                    self.inventory.clone(),
                    (j + i * self.columns) as usize,
                )));
            }
        }
    }
}

struct StoragePadding(NormalSlot);

impl Slot for StoragePadding {
    fn get_inventory(&self) -> Arc<dyn Inventory> {
        self.0.get_inventory()
    }
    fn get_index(&self) -> usize {
        self.0.get_index()
    }
    fn set_id(&self, id: usize) {
        self.0.set_id(id);
    }
    fn mark_dirty(&self) {
        self.0.mark_dirty();
    }
    fn can_insert(&self, _: &ItemStack) -> bool {
        false
    }
    fn can_take_items(&self, _: &dyn InventoryPlayer) -> bool {
        false
    }
}

impl ScreenHandler for GenericContainerScreenHandler {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn get_behaviour(&self) -> &ScreenHandlerBehaviour {
        &self.behaviour
    }

    fn get_behaviour_mut(&mut self) -> &mut ScreenHandlerBehaviour {
        &mut self.behaviour
    }

    fn on_closed(&mut self, player: &dyn InventoryPlayer) {
        self.default_on_closed(player);
        if let Some(save) = self.storage_save.take() {
            save();
        }
        if std::mem::take(&mut self.viewer_registered) {
            self.inventory.on_close();
        }
    }

    /// Quick move logic for generic containers.
    ///
    /// - From container: Move to player inventory (end first)
    /// - From player inventory: Move to container (start first)
    fn quick_move(&mut self, player: &dyn InventoryPlayer, slot_index: i32) -> ItemStack {
        let mut stack_left = ItemStack::EMPTY.clone();
        // Assuming bounds check passed for slot_index by caller or within quick_move spec
        let slot = self.get_behaviour().slots[slot_index as usize].clone();

        if slot.has_stack() && slot.can_take_items(player) {
            let mut slot_stack = slot.get_stack();
            stack_left = slot_stack.clone();

            if slot_index < i32::from(self.rows * 9) {
                // Move from inventory to player area (end)
                if !self.insert_item(
                    &mut slot_stack,
                    (self.rows * 9).into(),
                    self.get_behaviour().slots.len() as i32,
                    true,
                ) {
                    return ItemStack::EMPTY.clone();
                }
            } else if !self.insert_item(&mut slot_stack, 0, (self.rows * 9).into(), false) {
                // Move from player area to inventory (start)
                return ItemStack::EMPTY.clone();
            }

            // Check the resulting state of the slot stack after insert_item
            if slot_stack.is_empty() {
                slot.set_stack(ItemStack::EMPTY.clone());
            } else {
                slot.set_stack(slot_stack);
            }
        }

        stack_left
    }
}
