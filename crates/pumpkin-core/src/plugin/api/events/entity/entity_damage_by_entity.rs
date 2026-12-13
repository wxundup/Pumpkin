use std::sync::Arc;

use pumpkin_data::entity::EntityType;
use pumpkin_macros::{Event, cancellable};
use uuid::Uuid;

use crate::world::World;

/// An event that occurs when an entity takes damage from another entity.
#[cancellable]
#[derive(Event, Clone)]
pub struct EntityDamageByEntityEvent {
    pub world: Arc<World>,

    /// The ID of the entity taking damage.
    pub entity_id: i32,

    /// The ID of the damaging entity.
    pub damager_id: i32,

    /// The type of the damaging entity, which may have left the world already.
    pub damager_type: Option<&'static EntityType>,

    /// The ID of the entity responsible for the damage, such as the shooter of an arrow.
    pub cause_id: Option<i32>,

    /// The UUID of the projectile shooter / indirect owner, if different from the direct damager.
    pub shooter_uuid: Option<Uuid>,

    /// The amount of damage dealt.
    pub damage: f32,
    pub limits: super::DamageLimits,
    pub damager_age: i32,

    /// The damage cause.
    pub cause: String,
}
