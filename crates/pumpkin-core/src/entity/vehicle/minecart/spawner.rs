use std::sync::{Mutex, PoisonError};

use pumpkin_data::entity::EntityStatus;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::bedrock::server::actor_event::ActorEventID;

use crate::{block::entities::mob_spawner::BaseSpawner, entity::Entity};

/// Vanilla `MinecartSpawner`.
pub(super) struct SpawnerMinecart {
    spawner: Mutex<BaseSpawner>,
}

impl SpawnerMinecart {
    pub(super) fn new() -> Self {
        Self {
            spawner: Mutex::new(BaseSpawner::default()),
        }
    }

    pub(super) fn tick(&self, entity: &Entity) {
        let world = entity.world.load();
        let pos = entity.block_pos.load();
        let delayed = self
            .spawner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .server_tick(&world, pos);
        if delayed {
            // Vanilla `MinecartSpawner.spawner.broadcastEvent`: broadcasts entity event 1.
            world.broadcast_entity_event(entity, EntityStatus::Jump, ActorEventID::None);
        }
    }

    pub(super) fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.spawner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .save(nbt);
    }

    pub(super) fn read_nbt(&self, nbt: &NbtCompound) {
        *self.spawner.lock().unwrap_or_else(PoisonError::into_inner) = BaseSpawner::load(nbt);
    }
}
