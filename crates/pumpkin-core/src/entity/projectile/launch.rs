//! Launching projectiles for an entity without an item, as plugins do.

use std::sync::Arc;

use pumpkin_data::{entity::EntityType, item::Item, item_stack::ItemStack};
use pumpkin_util::math::vector3::Vector3;

use super::{
    ThrownItemEntity,
    arrow::{ArrowEntity, ArrowPickup},
    egg::EggEntity,
    ender_pearl::EnderPearlEntity,
    fireball::FireballEntity,
    small_fireball::SmallFireballEntity,
    snowball::SnowballEntity,
    splash_potion::SplashPotionEntity,
    trident::TridentEntity,
    wind_charge::{WIND_CHARGE_GRAVITY, WindChargeEntity},
};
use crate::{
    entity::{Entity, EntityBase},
    world::World,
};

/// A projectile that [`launch`] can shoot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Launchable {
    Arrow,
    Snowball,
    Egg,
    EnderPearl,
    SplashPotion,
    Fireball,
    SmallFireball,
    Trident,
    WindCharge,
}

// Vanilla throws these with 1.5, potions with 0.5 and 20 degrees upward.
const THROW_POWER: f32 = 1.5;
const POTION_POWER: f32 = 0.5;
const POTION_ROLL: f32 = -20.0;
// A fully drawn bow and a thrown trident.
const ARROW_POWER: f32 = 3.0;
const TRIDENT_POWER: f32 = 2.5;
const DIVERGENCE: f32 = 1.0;

/// Shoots a projectile from the eyes of `shooter` along its view, owned by it.
///
/// Speed and spread are the ones of the vanilla item. Returns `None` when the world refuses
/// the spawn.
pub fn launch(shooter: &Entity, kind: Launchable) -> Option<Arc<dyn EntityBase>> {
    let world = shooter.world.load_full();
    let (yaw, pitch) = (shooter.yaw.load(), shooter.pitch.load());
    let eyes = shooter.get_eye_pos();
    let base = |entity_type| Entity::new(world.clone(), eyes, entity_type);
    let thrown = |projectile: &ThrownItemEntity| {
        projectile.set_velocity_from(pitch, yaw, 0.0, THROW_POWER, DIVERGENCE);
    };

    let projectile: Arc<dyn EntityBase> = match kind {
        Launchable::Arrow => {
            let arrow = ArrowEntity::new_shot(
                base(&EntityType::ARROW),
                shooter,
                &ItemStack::new(1, &Item::ARROW),
                ArrowPickup::Disallowed,
            );
            arrow.set_velocity_from_rotation(pitch, yaw, 0.0, ARROW_POWER, DIVERGENCE);
            Arc::new(arrow)
        }
        Launchable::Snowball => {
            let snowball = SnowballEntity::new_shot(base(&EntityType::SNOWBALL), shooter);
            thrown(&snowball.thrown);
            Arc::new(snowball)
        }
        Launchable::Egg => {
            let egg = EggEntity::new_shot(base(&EntityType::EGG), shooter);
            thrown(&egg.thrown);
            Arc::new(egg)
        }
        Launchable::EnderPearl => {
            let pearl = EnderPearlEntity::new_shot(base(&EntityType::ENDER_PEARL), shooter);
            thrown(&pearl.thrown);
            Arc::new(pearl)
        }
        Launchable::SplashPotion => {
            let potion = SplashPotionEntity::new_shot(base(&EntityType::SPLASH_POTION), shooter);
            potion
                .thrown
                .set_velocity_from(pitch, yaw, POTION_ROLL, POTION_POWER, DIVERGENCE);
            Arc::new(potion)
        }
        Launchable::Fireball => Arc::new(FireballEntity::new_shot(
            base(&EntityType::FIREBALL),
            shooter,
            view_direction(yaw, pitch),
        )),
        Launchable::SmallFireball => Arc::new(SmallFireballEntity::new_shot(
            base(&EntityType::SMALL_FIREBALL),
            shooter,
            view_direction(yaw, pitch),
        )),
        Launchable::Trident => {
            let trident = TridentEntity::new_shot(
                base(&EntityType::TRIDENT),
                shooter,
                ItemStack::new(1, &Item::TRIDENT),
                ArrowPickup::Disallowed,
            );
            trident.set_velocity_from_rotation(pitch, yaw, 0.0, TRIDENT_POWER, DIVERGENCE);
            Arc::new(trident)
        }
        Launchable::WindCharge => {
            let charge =
                ThrownItemEntity::new(base(&EntityType::WIND_CHARGE), shooter, WIND_CHARGE_GRAVITY);
            charge.entity.pos.store(eyes);
            thrown(&charge);
            Arc::new(WindChargeEntity::new_normal(charge))
        }
    };
    world.spawn_entity(projectile.clone()).then_some(projectile)
}

/// Spawns an arrow at `position` that flies with exactly `velocity`.
///
/// `owner` gets the credit for its hits. Returns `None` when the world refuses the spawn.
pub fn spawn_arrow(
    world: &Arc<World>,
    owner: Option<&Entity>,
    position: Vector3<f64>,
    velocity: Vector3<f64>,
    pickup: ArrowPickup,
) -> Option<Arc<dyn EntityBase>> {
    let entity = Entity::new(world.clone(), position, &EntityType::ARROW);
    let arrow = ArrowEntity::new_with_item(entity, owner, &ItemStack::new(1, &Item::ARROW), pickup);
    // No spread, and the direction with its length as the speed.
    arrow.set_velocity(velocity.x, velocity.y, velocity.z, velocity.length(), 0.0);
    let arrow: Arc<dyn EntityBase> = Arc::new(arrow);
    world.spawn_entity(arrow.clone()).then_some(arrow)
}

fn view_direction(yaw: f32, pitch: f32) -> Vector3<f64> {
    let (yaw, pitch) = (yaw.to_radians(), pitch.to_radians());
    Vector3::new(
        f64::from(-yaw.sin() * pitch.cos()),
        f64::from(-pitch.sin()),
        f64::from(yaw.cos() * pitch.cos()),
    )
}

#[cfg(test)]
mod tests {
    use super::view_direction;

    #[test]
    fn view_direction_follows_minecraft_angles() {
        // Yaw 0 looks south (+Z), yaw 90 west (-X), pitch -90 straight up.
        let south = view_direction(0.0, 0.0);
        assert!(south.x.abs() < 1e-6 && (south.z - 1.0).abs() < 1e-6);
        let west = view_direction(90.0, 0.0);
        assert!((west.x + 1.0).abs() < 1e-6 && west.z.abs() < 1e-6);
        let up = view_direction(0.0, -90.0);
        assert!((up.y - 1.0).abs() < 1e-6);
    }
}
