use pumpkin_data::damage::DamageType;
use pumpkin_macros::Event;
use pumpkin_util::math::vector3::Vector3;

/// An event that occurs when a hit lands on a living entity or a shield blocks it.
///
/// It fires before the health and absorption of the entity change. Hits within the damage
/// cooldown only fire it for the part that lands.
#[derive(Event, Clone)]
pub struct EntityDamagedEvent {
    /// The ID of the entity that was hit.
    pub entity_id: i32,

    /// The type of the damage.
    pub damage_type: DamageType,

    /// The ID of the entity that dealt the hit directly, such as an arrow.
    pub source_id: Option<i32>,

    /// The ID of the entity responsible for the hit, such as the shooter of an arrow.
    pub cause_id: Option<i32>,

    /// Where the damage came from.
    pub position: Option<Vector3<f64>>,

    /// The damage to health after armor, effects and absorption. Blocked hits have 0.
    pub damage: f32,
}
