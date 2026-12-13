use std::sync::Arc;

use pumpkin_data::damage::DamageType;
use pumpkin_macros::{Event, cancellable};

use crate::world::World;

/// Limits on damage to living entities after armour and potion effects.
#[derive(Debug, Default, Clone, Copy)]
pub struct DamageLimits {
    pub health: Option<f32>,
    pub combined: Option<f32>,
}

impl DamageLimits {
    #[must_use]
    pub fn apply(self, damage: f32, absorption: f32) -> f32 {
        let capped = self.combined.map_or(damage, |cap| damage.min(cap));
        self.health
            .map_or(capped, |cap| capped.min(absorption + cap))
    }
}

/// An event that occurs when an entity takes damage.
#[cancellable]
#[derive(Event, Clone)]
pub struct EntityDamageEvent {
    pub world: Arc<World>,

    /// The ID of the entity taking damage.
    pub entity_id: i32,

    /// The amount of damage taken.
    pub damage: f32,
    pub limits: DamageLimits,

    /// The damage type.
    pub damage_type: DamageType,
}

impl EntityDamageEvent {
    #[must_use]
    pub const fn new(
        world: Arc<World>,
        entity_id: i32,
        damage_type: DamageType,
        damage_amount: f32,
    ) -> Self {
        Self {
            world,
            entity_id,
            damage: damage_amount,
            limits: DamageLimits {
                health: None,
                combined: None,
            },
            damage_type,
            cancelled: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::DamageLimits;

    #[test]
    fn health_and_combined_caps_treat_absorption_differently() {
        let health = DamageLimits {
            health: Some(5.0),
            combined: None,
        };
        assert_eq!(health.apply(20.0, 4.0), 9.0);
        assert_eq!(health.apply(3.0, 4.0), 3.0);
        let both = DamageLimits {
            combined: Some(7.0),
            ..health
        };
        assert_eq!(both.apply(20.0, 4.0), 7.0);
        assert_eq!(both.apply(20.0, 1.0), 6.0);
    }
}
