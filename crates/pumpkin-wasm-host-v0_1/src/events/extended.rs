//! Events added to API 0.1 after its release.
//!
//! The released `event` variant cannot grow without breaking the plugins built against it, so
//! these events reach the guest through the optional `handle-extended-event` export.

use std::sync::Arc;

use pumpkin_core::{
    plugin::{
        BoxFuture, EventRoHandler, EventRwHandler,
        block::block_dispense_item::BlockDispenseItemEvent,
        entity::{
            entity_damage_by_entity::EntityDamageByEntityEvent, entity_damaged::EntityDamagedEvent,
        },
    },
    server::Server,
};
use pumpkin_wasm_host_common::{plugin::WasmPlugin, state::PluginHostState};
use tokio::sync::Mutex;
use wasmtime::component::Resource;

use super::{from_wasm_position, to_wasm_block_position, to_wasm_entity_type, to_wasm_position};
use crate::{
    living_entity::{from_wit_damage_type, to_wit_damage_type},
    pumpkin::plugin::event::{
        BlockDispenseItemEventData, EntityDamageByEntityExtendedEventData, EntityDamagedEventData,
        ExtendedEvent,
    },
};

pub struct WasmPluginExtendedEventHandler {
    pub handler_id: u32,
    pub plugin: Arc<WasmPlugin>,
}

/// Conversion between a server event and its `extended-event` case.
pub trait ToFromExtendedEvent {
    /// Builds the case, adding the resources it carries to `state`.
    fn to_extended_event(&self, state: &mut PluginHostState) -> ExtendedEvent;

    /// Takes over what a blocking handler may change and drops the resources of the case.
    fn apply_extended_event(&mut self, event: ExtendedEvent, state: &mut PluginHostState);
}

impl ToFromExtendedEvent for EntityDamagedEvent {
    fn to_extended_event(&self, _state: &mut PluginHostState) -> ExtendedEvent {
        ExtendedEvent::EntityDamagedEvent(EntityDamagedEventData {
            entity_id: self.entity_id,
            source_id: self.source_id,
            cause_id: self.cause_id,
            damage_type: to_wit_damage_type(&self.damage_type),
            damage: self.damage,
            position: self.position.map(to_wasm_position),
        })
    }

    // The hit has landed, so there is nothing to change.
    fn apply_extended_event(&mut self, _event: ExtendedEvent, _state: &mut PluginHostState) {}
}

impl ToFromExtendedEvent for EntityDamageByEntityEvent {
    fn to_extended_event(&self, _state: &mut PluginHostState) -> ExtendedEvent {
        ExtendedEvent::EntityDamageByEntityEvent(EntityDamageByEntityExtendedEventData {
            entity_id: self.entity_id,
            damager_id: self.damager_id,
            damager_type: self.damager_type.map(to_wasm_entity_type),
            cause_id: self.cause_id,
            damage: self.damage,
            cause: self.cause.clone(),
            cancelled: self.cancelled,
        })
    }

    fn apply_extended_event(&mut self, event: ExtendedEvent, _state: &mut PluginHostState) {
        if let ExtendedEvent::EntityDamageByEntityEvent(data) = event {
            self.cancelled = data.cancelled;
            self.damage = data.damage;
        }
    }
}

impl ToFromExtendedEvent for BlockDispenseItemEvent {
    fn to_extended_event(&self, state: &mut PluginHostState) -> ExtendedEvent {
        let world = state
            .add(self.world.clone())
            .expect("failed to add world resource");
        let item = state
            .add(Arc::new(Mutex::new(self.item.clone())))
            .expect("failed to add item stack resource");
        ExtendedEvent::BlockDispenseItemEvent(BlockDispenseItemEventData {
            world,
            block_pos: to_wasm_block_position(self.block_pos),
            item,
            cancelled: self.cancelled,
        })
    }

    fn apply_extended_event(&mut self, event: ExtendedEvent, state: &mut PluginHostState) {
        if let ExtendedEvent::BlockDispenseItemEvent(data) = event {
            if let Ok(item) = state.get(&data.item)
                && let Ok(item) = item.try_lock()
            {
                self.item = item.clone();
            }
            state.discard_to_be_removed(&data.world);
            state.discard_to_be_removed(&data.item);
            self.cancelled = data.cancelled;
        }
    }
}

/// The server event of an `entity-damaged-event` a guest built, for tests of the round trip.
#[must_use]
pub fn entity_damaged_from_wasm(data: &EntityDamagedEventData) -> EntityDamagedEvent {
    EntityDamagedEvent {
        entity_id: data.entity_id,
        damage_type: from_wit_damage_type(data.damage_type),
        source_id: data.source_id,
        cause_id: data.cause_id,
        position: data.position.map(from_wasm_position),
        damage: data.damage,
    }
}

impl WasmPluginExtendedEventHandler {
    /// Sends a copy of the event through the guest handler and returns it with the handler's
    /// changes applied.
    async fn dispatch<E: ToFromExtendedEvent + Send + 'static>(
        &self,
        server: Arc<Server>,
        mut event: E,
    ) -> wasmtime::Result<E> {
        let handler_id = self.handler_id;
        let function = self
            .plugin
            .instance::<crate::Plugin>()
            .handle_extended_event
            .ok_or_else(|| {
                wasmtime::Error::msg("Plugin does not export `handle-extended-event`")
            })?;
        self.plugin
            .store
            .call_guest(move |mut guest| {
                Box::pin(async move {
                    let (wasm_event, server_res) = guest.with(|mut store| {
                        let wasm_event = event.to_extended_event(store.data_mut());
                        match store.data_mut().add(server) {
                            Ok(resource) => Ok((wasm_event, resource)),
                            Err(error) => {
                                event.apply_extended_event(wasm_event, store.data_mut());
                                Err(error)
                            }
                        }
                    })?;
                    // Lowering hands the resources to the guest. Only a returned event gives
                    // them back to the host.
                    let (returned_event,) = guest
                        .call_func::<(
                            u32,
                            Resource<crate::pumpkin::plugin::server::Server>,
                            ExtendedEvent,
                        ), (ExtendedEvent,)>(
                            function, (handler_id, server_res, wasm_event)
                        )
                        .await?;
                    guest.with(|mut store| {
                        event.apply_extended_event(returned_event, store.data_mut());
                    });
                    Ok(event)
                })
            })
            .await
    }
}

impl<E: pumpkin_core::plugin::Payload + ToFromExtendedEvent + Clone + 'static> EventRoHandler<E>
    for WasmPluginExtendedEventHandler
{
    fn handle<'a>(&'a self, server: &'a Arc<Server>, event: &'a E) -> BoxFuture<'a, ()> {
        Box::pin(async {
            if self.plugin.would_wait_on_itself() {
                return;
            }
            if let Err(error) = self.dispatch(server.clone(), event.clone()).await {
                tracing::error!(handler_id = self.handler_id, %error, "Wasm extended event handler failed");
            }
        })
    }
}

impl<E: pumpkin_core::plugin::Payload + ToFromExtendedEvent + Clone + 'static> EventRwHandler<E>
    for WasmPluginExtendedEventHandler
{
    fn handle<'a>(&'a self, server: &'a Arc<Server>, event: &'a mut E) -> BoxFuture<'a, ()> {
        Box::pin(async {
            if self.plugin.would_wait_on_itself() {
                return;
            }
            match self.dispatch(server.clone(), event.clone()).await {
                Ok(updated_event) => *event = updated_event,
                Err(error) => {
                    tracing::error!(
                        handler_id = self.handler_id,
                        %error,
                        "Blocking Wasm extended event handler failed"
                    );
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_data::{damage::DamageType, entity::EntityType};
    use pumpkin_util::math::vector3::Vector3;

    use super::*;

    #[test]
    fn entity_damaged_keeps_its_attribution_across_the_boundary() {
        let event = EntityDamagedEvent {
            entity_id: 7,
            damage_type: DamageType::ARROW,
            source_id: Some(8),
            cause_id: Some(9),
            position: Some(Vector3::new(1.0, 2.0, 3.0)),
            damage: 4.5,
        };
        let ExtendedEvent::EntityDamagedEvent(data) =
            event.to_extended_event(&mut PluginHostState::new())
        else {
            panic!("wrong case");
        };
        let back = entity_damaged_from_wasm(&data);
        assert_eq!(back.entity_id, 7);
        assert_eq!(back.damage_type, DamageType::ARROW);
        assert_eq!(back.source_id, Some(8));
        assert_eq!(back.cause_id, Some(9));
        assert_eq!(back.position, Some(Vector3::new(1.0, 2.0, 3.0)));
        assert!((back.damage - 4.5).abs() < f32::EPSILON);
    }

    #[test]
    fn damage_by_entity_carries_the_damager_type_and_takes_back_changes() {
        let mut event = EntityDamageByEntityEvent {
            entity_id: 1,
            damager_id: 2,
            damager_type: Some(&EntityType::TNT),
            cause_id: Some(3),
            damage: 6.0,
            cause: "explosion".to_owned(),
            cancelled: false,
        };
        let ExtendedEvent::EntityDamageByEntityEvent(mut data) =
            event.to_extended_event(&mut PluginHostState::new())
        else {
            panic!("wrong case");
        };
        assert_eq!(data.damager_type.as_deref(), Some("minecraft:tnt"));
        assert_eq!(data.cause_id, Some(3));

        data.cancelled = true;
        data.damage = 1.0;
        event.apply_extended_event(
            ExtendedEvent::EntityDamageByEntityEvent(data),
            &mut PluginHostState::new(),
        );
        assert!(event.cancelled);
        assert!((event.damage - 1.0).abs() < f32::EPSILON);
        // What the guest cannot change stays as the server had it.
        assert_eq!(event.cause_id, Some(3));
    }
}
