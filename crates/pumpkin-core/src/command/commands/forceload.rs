use crate::command::argument_builder::{ArgumentBuilder, argument, command, literal};
use crate::command::argument_types::coordinates::Coordinates;
use crate::command::argument_types::coordinates::column_pos::ColumnPosArgumentType;
use crate::command::context::command_context::CommandContext;
use crate::command::errors::error_types::CommandErrorType;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use pumpkin_data::translation;
use pumpkin_util::PermissionLvl;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::TextComponent;

const DESCRIPTION: &str = "Constantly load chunks in the world.";
const PERMISSION: &str = "minecraft:command.forceload";

static ERROR_FAILED_ADD: CommandErrorType<0> = CommandErrorType::new(
    translation::java::COMMANDS_FORCELOAD_ADDED_FAILURE,
    "No world in source",
);
static ERROR_FAILED_REMOVE: CommandErrorType<0> = CommandErrorType::new(
    translation::java::COMMANDS_FORCELOAD_REMOVED_FAILURE,
    "No world in source",
);
static ERROR_NOT_TICKING: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_FORCELOAD_QUERY_FAILURE,
    translation::java::COMMANDS_FORCELOAD_QUERY_FAILURE,
);
static ERROR_FAILED_QUERY: CommandErrorType<0> = CommandErrorType::new(
    translation::java::COMMANDS_FORCELOAD_QUERY_FAILURE,
    "No world in source",
);
static ERROR_TOO_MANY: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_FORCELOAD_TOOBIG,
    "Too many chunks",
);

struct ForceloadAddExecutor;

impl CommandExecutor for ForceloadAddExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let from_pos = ColumnPosArgumentType::get_column_pos(context, "from")?;

        let to_pos = if context.get_argument::<Coordinates>("to").is_ok() {
            ColumnPosArgumentType::get_column_pos(context, "to")?
        } else {
            from_pos
        };

        let world = context
            .source
            .world
            .as_ref()
            .ok_or_else(|| ERROR_FAILED_ADD.create_without_context())?;

        let chunk_x_start = from_pos.0.x >> 4;
        let chunk_z_start = from_pos.0.y >> 4;

        let chunk_x_end = to_pos.0.x >> 4;
        let chunk_z_end = to_pos.0.y >> 4;

        let min_x = chunk_x_start.min(chunk_x_end);
        let max_x = chunk_x_start.max(chunk_x_end);
        let min_z = chunk_z_start.min(chunk_z_end);
        let max_z = chunk_z_start.max(chunk_z_end);

        let count_x = max_x - min_x + 1;
        let count_z = max_z - min_z + 1;
        let total_chunks = count_x * count_z;

        if total_chunks > 256 {
            return Err(ERROR_TOO_MANY.create_without_context(
                TextComponent::text("256"),
                TextComponent::text(total_chunks.to_string()),
            ));
        }

        let mut forced = world
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut chunk_loading = world
            .level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for x in min_x..=max_x {
            for z in min_z..=max_z {
                let pos = Vector2::new(x, z);
                if forced.insert(pos) {
                    chunk_loading.add_force_ticket(pos);
                }
            }
        }
        chunk_loading.send_change();
        drop(chunk_loading);
        drop(forced);

        world.update_active_chunks();

        let dimension_name = world.dimension.minecraft_name.to_string();

        let text = if total_chunks == 1 {
            TextComponent::translate_cross(
                translation::java::COMMANDS_FORCELOAD_ADDED_SINGLE,
                translation::java::COMMANDS_FORCELOAD_ADDED_SINGLE,
                [
                    TextComponent::text(format!("[{min_x}, {min_z}]")),
                    TextComponent::text(dimension_name),
                ],
            )
        } else {
            TextComponent::translate_cross(
                translation::java::COMMANDS_FORCELOAD_ADDED_MULTIPLE,
                translation::java::COMMANDS_FORCELOAD_ADDED_MULTIPLE,
                [
                    TextComponent::text(total_chunks.to_string()),
                    TextComponent::text(dimension_name),
                    TextComponent::text(format!("[{min_x}, {min_z}]")),
                    TextComponent::text(format!("[{max_x}, {max_z}]")),
                ],
            )
        };
        context.source.send_feedback(text, true);

        Ok(total_chunks)
    }
}

struct ForceloadRemoveExecutor;

impl CommandExecutor for ForceloadRemoveExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let from_pos = ColumnPosArgumentType::get_column_pos(context, "from")?;

        let to_pos = if context.get_argument::<Coordinates>("to").is_ok() {
            ColumnPosArgumentType::get_column_pos(context, "to")?
        } else {
            from_pos
        };

        let world = context
            .source
            .world
            .as_ref()
            .ok_or_else(|| ERROR_FAILED_REMOVE.create_without_context())?;

        let chunk_x_start = from_pos.0.x >> 4;
        let chunk_z_start = from_pos.0.y >> 4;

        let chunk_x_end = to_pos.0.x >> 4;
        let chunk_z_end = to_pos.0.y >> 4;

        let min_x = chunk_x_start.min(chunk_x_end);
        let max_x = chunk_x_start.max(chunk_x_end);
        let min_z = chunk_z_start.min(chunk_z_end);
        let max_z = chunk_z_start.max(chunk_z_end);

        let count_x = max_x - min_x + 1;
        let count_z = max_z - min_z + 1;
        let total_chunks = count_x * count_z;

        if total_chunks > 256 {
            return Err(ERROR_TOO_MANY.create_without_context(
                TextComponent::text("256"),
                TextComponent::text(total_chunks.to_string()),
            ));
        }

        let mut forced = world
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut chunk_loading = world
            .level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for x in min_x..=max_x {
            for z in min_z..=max_z {
                let pos = Vector2::new(x, z);
                if forced.remove(&pos) {
                    chunk_loading.remove_force_ticket(pos);
                }
            }
        }
        chunk_loading.send_change();
        drop(chunk_loading);
        drop(forced);

        world.update_active_chunks();

        let dimension_name = world.dimension.minecraft_name.to_string();

        let text = if total_chunks == 1 {
            TextComponent::translate_cross(
                translation::java::COMMANDS_FORCELOAD_REMOVED_SINGLE,
                translation::java::COMMANDS_FORCELOAD_REMOVED_SINGLE,
                [
                    TextComponent::text(format!("[{min_x}, {min_z}]")),
                    TextComponent::text(dimension_name),
                ],
            )
        } else {
            TextComponent::translate_cross(
                translation::java::COMMANDS_FORCELOAD_REMOVED_MULTIPLE,
                translation::java::COMMANDS_FORCELOAD_REMOVED_MULTIPLE,
                [
                    TextComponent::text(total_chunks.to_string()),
                    TextComponent::text(dimension_name),
                    TextComponent::text(format!("[{min_x}, {min_z}]")),
                    TextComponent::text(format!("[{max_x}, {max_z}]")),
                ],
            )
        };
        context.source.send_feedback(text, true);

        Ok(total_chunks)
    }
}

struct ForceloadRemoveAllExecutor;

impl CommandExecutor for ForceloadRemoveAllExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let world = context
            .source
            .world
            .as_ref()
            .ok_or_else(|| ERROR_FAILED_REMOVE.create_without_context())?;

        let removed_count = {
            let mut forced = world
                .forced_chunks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let count = forced.len();
            let mut chunk_loading = world
                .level
                .chunk_loading
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for pos in forced.drain() {
                chunk_loading.remove_force_ticket(pos);
            }
            chunk_loading.send_change();
            count
        };

        world.update_active_chunks();

        let dimension_name = world.dimension.minecraft_name.to_string();

        let text = TextComponent::translate_cross(
            translation::java::COMMANDS_FORCELOAD_REMOVED_ALL,
            translation::java::COMMANDS_FORCELOAD_REMOVED_ALL,
            [TextComponent::text(dimension_name)],
        );
        context.source.send_feedback(text, true);

        Ok(removed_count as i32)
    }
}

struct ForceloadQueryExecutor;

impl CommandExecutor for ForceloadQueryExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let world = context
            .source
            .world
            .as_ref()
            .ok_or_else(|| ERROR_FAILED_QUERY.create_without_context())?;
        let pos = ColumnPosArgumentType::get_column_pos(context, "pos")?;
        let chunk_pos = Vector2::new(pos.0.x >> 4, pos.0.y >> 4);
        let chunk_text = TextComponent::text(format!("[{}, {}]", chunk_pos.x, chunk_pos.y));
        let dimension_text = TextComponent::text(world.dimension.minecraft_name.to_string());

        let is_forced = world
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&chunk_pos);
        if !is_forced {
            return Err(
                ERROR_NOT_TICKING.create_without_context_args_slice(&[chunk_text, dimension_text])
            );
        }
        context.source.send_feedback(
            TextComponent::translate_cross(
                translation::java::COMMANDS_FORCELOAD_QUERY_SUCCESS,
                translation::java::COMMANDS_FORCELOAD_QUERY_SUCCESS,
                [chunk_text, dimension_text],
            ),
            false,
        );
        Ok(1)
    }
}

struct ForceloadListExecutor;

impl CommandExecutor for ForceloadListExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let world = context
            .source
            .world
            .as_ref()
            .ok_or_else(|| ERROR_FAILED_QUERY.create_without_context())?;
        let dimension_name = world.dimension.minecraft_name.to_string();

        let mut forced: Vec<Vector2<i32>> = world
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .copied()
            .collect();
        // Vanilla sorts by `ChunkPos.pack`
        forced.sort_by_key(|pos| i64::from(pos.x as u32) | (i64::from(pos.y) << 32));
        let count = forced.len();

        if count == 0 {
            context.source.send_error(TextComponent::translate_cross(
                translation::java::COMMANDS_FORCELOAD_ADDED_NONE,
                translation::java::COMMANDS_FORCELOAD_ADDED_NONE,
                [TextComponent::text(dimension_name)],
            ));
            return Ok(0);
        }

        let list = forced
            .iter()
            .map(|pos| format!("[{}, {}]", pos.x, pos.y))
            .collect::<Vec<_>>()
            .join(", ");
        let text = if count == 1 {
            TextComponent::translate_cross(
                translation::java::COMMANDS_FORCELOAD_LIST_SINGLE,
                translation::java::COMMANDS_FORCELOAD_LIST_SINGLE,
                [
                    TextComponent::text(dimension_name),
                    TextComponent::text(list),
                ],
            )
        } else {
            TextComponent::translate_cross(
                translation::java::COMMANDS_FORCELOAD_LIST_MULTIPLE,
                translation::java::COMMANDS_FORCELOAD_LIST_MULTIPLE,
                [
                    TextComponent::text(count.to_string()),
                    TextComponent::text(dimension_name),
                    TextComponent::text(list),
                ],
            )
        };
        context.source.send_feedback(text, false);
        Ok(count as i32)
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Two),
    ));

    let builder = command("forceload", DESCRIPTION)
        .requires(PERMISSION)
        .then(
            literal("add").then(
                argument("from", ColumnPosArgumentType)
                    .executes(ForceloadAddExecutor)
                    .then(argument("to", ColumnPosArgumentType).executes(ForceloadAddExecutor)),
            ),
        )
        .then(
            literal("remove")
                .then(literal("all").executes(ForceloadRemoveAllExecutor))
                .then(
                    argument("from", ColumnPosArgumentType)
                        .executes(ForceloadRemoveExecutor)
                        .then(
                            argument("to", ColumnPosArgumentType).executes(ForceloadRemoveExecutor),
                        ),
                ),
        )
        .then(
            literal("query")
                .executes(ForceloadListExecutor)
                .then(argument("pos", ColumnPosArgumentType).executes(ForceloadQueryExecutor)),
        );

    dispatcher.register(builder);
}
