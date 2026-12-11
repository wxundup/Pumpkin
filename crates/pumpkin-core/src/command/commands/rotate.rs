use std::sync::Arc;

use pumpkin_data::translation;
use pumpkin_util::PermissionLvl;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::{Axis, Vector3};
use pumpkin_util::math::{atan2, wrap_degrees};
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::TextComponent;

use crate::command::argument_builder::{ArgumentBuilder, argument, command, literal};
use crate::command::argument_types::coordinates::Coordinates;
use crate::command::argument_types::coordinates::rotation::RotationArgumentType;
use crate::command::argument_types::coordinates::vec3::Vec3ArgumentType;
use crate::command::argument_types::entity::EntityArgumentType;
use crate::command::argument_types::entity_anchor::{
    EntityAnchor, EntityAnchorArgumentType, EntityAnchorExt,
};
use crate::command::context::command_context::CommandContext;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use crate::entity::EntityBase;

const DESCRIPTION: &str = "Changes the rotation of an entity.";
const PERMISSION: &str = "minecraft:command.rotate";

/// Vanilla `Entity.lookAt`.
#[expect(
    clippy::imprecise_flops,
    reason = "vanilla uses Math.sqrt(xd * xd + zd * zd), hypot rounds differently"
)]
pub(super) fn look_at_rotation(from: &Vector3<f64>, to: &Vector3<f64>) -> (f32, f32) {
    let pi = f64::from(std::f32::consts::PI);
    let (dx, dy, dz) = (to.x - from.x, to.y - from.y, to.z - from.z);
    let horizontal = (dx * dx + dz * dz).sqrt();
    let pitch = wrap_degrees((-(atan2(dy, horizontal) * 180.0 / pi)) as f32);
    let yaw = wrap_degrees((atan2(dz, dx) * 180.0 / pi) as f32 - 90.0);
    (yaw, pitch)
}

/// Vanilla `PositionMoveRotation.calculateAbsolute` applied to the rotation change a command
/// passes on: relative parts become an offset from the current rotation after `wrap`.
pub(super) fn absolute_rotation(
    target: &dyn EntityBase,
    rotation: &Coordinates,
    rot: Vector2<f32>,
    wrap: fn(f32) -> f32,
) -> (f32, f32) {
    let entity = target.get_entity();
    let (yaw, pitch) = (entity.yaw.load(), entity.pitch.load());
    let (yaw_offset, yaw_change) = if rotation.is_relative(Axis::Y) {
        (yaw, rot.y - yaw)
    } else {
        (0.0, rot.y)
    };
    let (pitch_offset, pitch_change) = if rotation.is_relative(Axis::X) {
        (pitch, rot.x - pitch)
    } else {
        (0.0, rot.x)
    };
    (
        yaw_offset + wrap(yaw_change),
        (pitch_offset + wrap(pitch_change)).clamp(-90.0, 90.0),
    )
}

fn rotate_entity(target: &Arc<dyn EntityBase>, yaw: f32, pitch: f32) {
    let entity = target.get_entity();
    let pos = entity.pos.load();
    let world = entity.world.load_full();
    target.teleport(pos, Some(yaw), Some(pitch.clamp(-90.0, 90.0)), world);
}

fn send_success_message(context: &CommandContext, target: &dyn EntityBase) {
    let target_name = target.get_display_name();
    context.source.send_feedback(
        TextComponent::translate_cross(
            translation::java::COMMANDS_ROTATE_SUCCESS,
            translation::java::COMMANDS_ROTATE_SUCCESS,
            [target_name],
        ),
        true,
    );
}

struct RotateToRotationExecutor;

impl CommandExecutor for RotateToRotationExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let target = EntityArgumentType::get_entity(context, "target")?;
        let rotation = RotationArgumentType::get(context, "rotation")?;
        let rot = rotation.rotation(&context.source);
        let (yaw, pitch) = absolute_rotation(target.as_ref(), &rotation, rot, |change| change);

        rotate_entity(&target, yaw, pitch);
        send_success_message(context, target.as_ref());

        Ok(1)
    }
}

struct RotateFacingLocationExecutor;

impl CommandExecutor for RotateFacingLocationExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let target = EntityArgumentType::get_entity(context, "target")?;
        let facing_pos =
            Vec3ArgumentType::get_coordinates(context, "facingLocation")?.resolve(&context.source);

        let looking_from = context
            .source
            .entity_anchor
            .position_at_entity(target.get_entity());

        let (yaw, pitch) = look_at_rotation(&looking_from, &facing_pos);

        rotate_entity(&target, yaw, pitch);
        send_success_message(context, target.as_ref());

        Ok(1)
    }
}

struct RotateFacingEntityExecutor {
    has_anchor: bool,
}

impl CommandExecutor for RotateFacingEntityExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let target = EntityArgumentType::get_entity(context, "target")?;
        let facing_entity = EntityArgumentType::get_entity(context, "facingEntity")?;
        let anchor = if self.has_anchor {
            EntityAnchorArgumentType::get(context, "facingAnchor")?
        } else {
            EntityAnchor::Feet
        };

        let looking_from = context
            .source
            .entity_anchor
            .position_at_entity(target.get_entity());

        let looking_towards = anchor.position_at_entity(facing_entity.get_entity());

        let (yaw, pitch) = look_at_rotation(&looking_from, &looking_towards);

        rotate_entity(&target, yaw, pitch);
        send_success_message(context, target.as_ref());

        Ok(1)
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Two),
    ));

    dispatcher.register(
        command("rotate", DESCRIPTION).requires(PERMISSION).then(
            argument("target", EntityArgumentType::Entity)
                .then(argument("rotation", RotationArgumentType).executes(RotateToRotationExecutor))
                .then(
                    literal("facing")
                        .then(
                            literal("entity").then(
                                argument("facingEntity", EntityArgumentType::Entity)
                                    .executes(RotateFacingEntityExecutor { has_anchor: false })
                                    .then(
                                        argument("facingAnchor", EntityAnchorArgumentType)
                                            .executes(RotateFacingEntityExecutor {
                                                has_anchor: true,
                                            }),
                                    ),
                            ),
                        )
                        .then(
                            argument("facingLocation", Vec3ArgumentType::Default)
                                .executes(RotateFacingLocationExecutor),
                        ),
                ),
        ),
    );
}
