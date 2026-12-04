use pumpkin_data::item_stack::ItemStack;
use pumpkin_macros::{Event, cancellable};
use pumpkin_util::math::position::BlockPos;
use std::sync::Arc;

use crate::world::World;

/// An event that occurs when a dispenser is about to dispense an item.
///
/// It fires together with [`super::block_dispense::BlockDispenseEvent`], which only names the
/// item. Cancelling either one keeps the item in the dispenser.
#[cancellable]
#[derive(Event, Clone)]
pub struct BlockDispenseItemEvent {
    pub world: Arc<World>,
    pub block_pos: BlockPos,
    pub item: ItemStack,
}

impl BlockDispenseItemEvent {
    #[must_use]
    pub const fn new(world: Arc<World>, block_pos: BlockPos, item: ItemStack) -> Self {
        Self {
            world,
            block_pos,
            item,
            cancelled: false,
        }
    }
}
