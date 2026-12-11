use std::sync::{Arc, atomic::Ordering};

use pumpkin_util::math::position::BlockPos;
use pumpkin_world::tick::TickPriority;

use crate::{block::entities::BlockEntity, world::World};

pub use pumpkin_inventory::ViewerCountTracker;

/// Vanilla `ContainerOpenersCounter.CHECK_TICK_DELAY`.
const CHECK_TICK_DELAY: u8 = 5;

pub fn schedule_recheck(world: &World, position: &BlockPos) {
    world.schedule_block_tick(
        world.get_block(position),
        *position,
        CHECK_TICK_DELAY,
        TickPriority::Normal,
    );
}

pub trait ViewerCountTrackerExt {
    fn update_viewer_count<T>(&self, entity: &T, world: &Arc<World>, position: &BlockPos)
    where
        T: BlockEntity + ViewerCountListener + 'static;

    fn recheck_viewer_count<T>(&self, entity: &T, world: &Arc<World>, position: &BlockPos)
    where
        T: BlockEntity + ViewerCountListener + 'static;
}

impl ViewerCountTrackerExt for ViewerCountTracker {
    fn update_viewer_count<T>(&self, entity: &T, world: &Arc<World>, position: &BlockPos)
    where
        T: BlockEntity + ViewerCountListener + 'static,
    {
        let current = self.current.load(Ordering::Relaxed);
        let old = self.old.swap(current, Ordering::Relaxed);
        if old != current {
            match (old, current) {
                (n, 0) if n > 0 => {
                    entity.on_container_close(world, position);
                }
                (0, n) if n > 0 => {
                    entity.on_container_open(world, position);
                }
                _ => {} // Ignore
            }

            entity.on_viewer_count_update(world, position, old, current);
        }
    }

    // ponytail: skips vanilla's recount of players in range, closing a screen already decrements
    fn recheck_viewer_count<T>(&self, entity: &T, world: &Arc<World>, position: &BlockPos)
    where
        T: BlockEntity + ViewerCountListener + 'static,
    {
        self.update_viewer_count(entity, world, position);
        let current = self.current.load(Ordering::Relaxed);
        if current > 0 {
            entity.on_viewer_count_update(world, position, current, current);
            schedule_recheck(world, position);
        }
    }
}

pub trait ViewerCountListener: Send + Sync {
    fn on_container_open(&self, _world: &Arc<World>, _position: &BlockPos) {}

    fn on_container_close(&self, _world: &Arc<World>, _position: &BlockPos) {}

    fn on_viewer_count_update(
        &self,
        _world: &Arc<World>,
        _position: &BlockPos,
        _old: u16,
        _new: u16,
    ) {
    }
}
