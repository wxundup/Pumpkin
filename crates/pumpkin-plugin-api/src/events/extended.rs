//! Events added to API 0.1 after its release.
//!
//! They use their own registration call and export, because the released `Event` variant
//! cannot grow without breaking plugins that were built against it.

use std::{
    marker::PhantomData,
    sync::{Arc, atomic::Ordering},
};

pub use crate::wit::pumpkin::plugin::event::{
    BlockDispenseItemEventData, EntityDamageByEntityExtendedEventData, EntityDamagedEventData,
    ExtendedEvent, ExtendedEventType,
};
use crate::{Context, Result, Server, events::EventPriority};

use super::{EXTENDED_EVENT_HANDLERS, NEXT_HANDLER_ID};

/// Connects an event marker type to its case of [`ExtendedEvent`].
pub trait FromIntoExtendedEvent: Sized {
    /// The discriminant used by the host to identify this event.
    const EVENT_TYPE: ExtendedEventType;

    /// The WIT-generated data record carried by this event.
    type Data;

    /// Extracts the event data, or hands the event back when it is another case.
    fn data_from_event(event: ExtendedEvent) -> core::result::Result<Self::Data, ExtendedEvent>;

    /// Wraps event data back into its [`ExtendedEvent`] case.
    fn data_into_event(data: Self::Data) -> ExtendedEvent;
}

/// A handler for one extended event.
pub trait ExtendedEventHandler<E: FromIntoExtendedEvent> {
    /// Processes the event and returns the data, changed or not.
    fn handle(&self, server: Server, event: E::Data) -> E::Data;
}

pub(crate) trait ErasedExtendedEventHandler: Send + Sync {
    fn handle_erased(&self, server: Server, event: ExtendedEvent) -> ExtendedEvent;
}

struct HandlerWrapper<E, H> {
    handler: H,
    _phantom: PhantomData<E>,
}

impl<E: FromIntoExtendedEvent + Send + Sync, H: ExtendedEventHandler<E> + Send + Sync>
    ErasedExtendedEventHandler for HandlerWrapper<E, H>
{
    fn handle_erased(&self, server: Server, event: ExtendedEvent) -> ExtendedEvent {
        match E::data_from_event(event) {
            Ok(data) => E::data_into_event(self.handler.handle(server, data)),
            Err(event) => event,
        }
    }
}

impl Context {
    /// Registers a handler for an event that was added after the release of API 0.1.
    ///
    /// A blocking handler changes the event with the data it returns.
    pub fn register_extended_event_handler<
        E: FromIntoExtendedEvent + Send + Sync + 'static,
        H: ExtendedEventHandler<E> + Send + Sync + 'static,
    >(
        &self,
        handler: H,
        event_priority: EventPriority,
        blocking: bool,
    ) -> Result<u32> {
        let id = NEXT_HANDLER_ID.fetch_add(1, Ordering::Relaxed);
        let wrapped = HandlerWrapper {
            handler,
            _phantom: PhantomData::<E>,
        };
        EXTENDED_EVENT_HANDLERS
            .lock()
            .map_err(|e| e.to_string())?
            .insert(id, Arc::new(wrapped));

        self.register_extended_event(id, E::EVENT_TYPE, event_priority, blocking);
        Ok(id)
    }
}

/// A hit that landed on a living entity or was blocked by its shield, after armor, effects
/// and absorption.
pub struct EntityDamagedEvent;

impl FromIntoExtendedEvent for EntityDamagedEvent {
    const EVENT_TYPE: ExtendedEventType = ExtendedEventType::EntityDamagedEvent;
    type Data = EntityDamagedEventData;

    fn data_from_event(event: ExtendedEvent) -> core::result::Result<Self::Data, ExtendedEvent> {
        match event {
            ExtendedEvent::EntityDamagedEvent(data) => Ok(data),
            other => Err(other),
        }
    }

    fn data_into_event(data: Self::Data) -> ExtendedEvent {
        ExtendedEvent::EntityDamagedEvent(data)
    }
}

/// An entity is about to take damage from another entity. Unlike
/// [`EntityDamageByEntityEvent`](super::EntityDamageByEntityEvent) it names the type of the
/// damager and the entity responsible for it.
pub struct EntityDamageByEntityExtendedEvent;

impl FromIntoExtendedEvent for EntityDamageByEntityExtendedEvent {
    const EVENT_TYPE: ExtendedEventType = ExtendedEventType::EntityDamageByEntityEvent;
    type Data = EntityDamageByEntityExtendedEventData;

    fn data_from_event(event: ExtendedEvent) -> core::result::Result<Self::Data, ExtendedEvent> {
        match event {
            ExtendedEvent::EntityDamageByEntityEvent(data) => Ok(data),
            other => Err(other),
        }
    }

    fn data_into_event(data: Self::Data) -> ExtendedEvent {
        ExtendedEvent::EntityDamageByEntityEvent(data)
    }
}

/// A dispenser is about to dispense an item. The data carries a copy of the stack; setting
/// `cancelled` keeps the item in the dispenser.
pub struct BlockDispenseItemEvent;

impl FromIntoExtendedEvent for BlockDispenseItemEvent {
    const EVENT_TYPE: ExtendedEventType = ExtendedEventType::BlockDispenseItemEvent;
    type Data = BlockDispenseItemEventData;

    fn data_from_event(event: ExtendedEvent) -> core::result::Result<Self::Data, ExtendedEvent> {
        match event {
            ExtendedEvent::BlockDispenseItemEvent(data) => Ok(data),
            other => Err(other),
        }
    }

    fn data_into_event(data: Self::Data) -> ExtendedEvent {
        ExtendedEvent::BlockDispenseItemEvent(data)
    }
}
