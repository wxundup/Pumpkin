use pumpkin_data::environment_attribute::{DayTimeline, MoonTimeline, VillagerScheduleTimeline};
use pumpkin_data::translation;
use pumpkin_util::PermissionLvl;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::TextComponent;

use crate::command::argument_builder::{ArgumentBuilder, argument, command, literal};
use crate::command::argument_types::core::float::FloatArgumentType;
use crate::command::argument_types::identifier::IdentifierArgumentType;
use crate::command::argument_types::resource::ResourceArgument;
use crate::command::argument_types::time::TimeArgumentType;
use crate::command::context::command_context::CommandContext;
use crate::command::errors::error_types::CommandErrorType;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use crate::world::time::LevelTime;
use pumpkin_util::identifier::Identifier;
use std::any::Any;

const DESCRIPTION: &str = "Query or modify the world time and clocks.";
const PERMISSION: &str = "minecraft:command.time";

const DEFAULT_CLOCK: &str = "minecraft:overworld";

static TIMELINE_REGISTRY: &Identifier = &Identifier::vanilla_static("timeline");
static WORLD_CLOCK_REGISTRY: &Identifier = &Identifier::vanilla_static("world_clock");

static WORLD_CLOCKS: [&str; 2] = [DEFAULT_CLOCK, "minecraft:the_end"];

static TIMELINES: [(&str, Option<i32>); 4] = [
    ("minecraft:day", Some(DayTimeline::PERIOD_TICKS)),
    ("minecraft:early_game", None),
    ("minecraft:moon", Some(MoonTimeline::PERIOD_TICKS)),
    (
        "minecraft:villager_schedule",
        Some(VillagerScheduleTimeline::PERIOD_TICKS),
    ),
];

const TIME_MARKERS: [(&str, i32); 6] = [
    ("minecraft:day", DayTimeline::DAY_TIME_MARKER),
    ("minecraft:midnight", DayTimeline::MIDNIGHT_TIME_MARKER),
    ("minecraft:night", DayTimeline::NIGHT_TIME_MARKER),
    ("minecraft:noon", DayTimeline::NOON_TIME_MARKER),
    (
        "minecraft:roll_village_siege",
        DayTimeline::ROLL_VILLAGE_SIEGE_TIME_MARKER,
    ),
    (
        "minecraft:wake_up_from_sleep",
        DayTimeline::WAKE_UP_FROM_SLEEP_TIME_MARKER,
    ),
];

static TIMELINE_ARGUMENT: ResourceArgument = ResourceArgument(TIMELINE_REGISTRY, &|id| {
    let id = id.to_string();
    TIMELINES
        .iter()
        .find(|(name, _)| *name == id)
        .map(|timeline| timeline as &(dyn Any + Send + Sync))
});
static WORLD_CLOCK_ARGUMENT: ResourceArgument = ResourceArgument(WORLD_CLOCK_REGISTRY, &|id| {
    let id = id.to_string();
    WORLD_CLOCKS
        .iter()
        .find(|name| **name == id)
        .map(|clock| clock as &(dyn Any + Send + Sync))
});
static ERROR_WRONG_TIMELINE_FOR_CLOCK: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_TIME_WRONG_TIMELINE_FOR_CLOCK,
    translation::java::COMMANDS_TIME_WRONG_TIMELINE_FOR_CLOCK,
);
static ERROR_NO_TIME_MARKER_FOUND: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_TIME_NO_TIME_MARKER_FOUND,
    translation::java::COMMANDS_TIME_NO_TIME_MARKER_FOUND,
);
static ERROR_ALREADY_AT_TIME_MARKER: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_TIME_SET_ALREADY_AT_TIME_MARKER,
    translation::java::COMMANDS_TIME_SET_ALREADY_AT_TIME_MARKER,
);
static ERROR_ALREADY_AT_TIME: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_TIME_SET_ALREADY_AT_TIME,
    translation::java::COMMANDS_TIME_SET_ALREADY_AT_TIME,
);
static ERROR_ALREADY_PAUSED: CommandErrorType<1> = CommandErrorType::new(
    translation::java::COMMANDS_TIME_PAUSE_ALREADY_PAUSED,
    translation::java::COMMANDS_TIME_PAUSE_ALREADY_PAUSED,
);
static ERROR_ALREADY_RUNNING: CommandErrorType<1> = CommandErrorType::new(
    translation::java::COMMANDS_TIME_PAUSE_ALREADY_RUNNING,
    translation::java::COMMANDS_TIME_PAUSE_ALREADY_RUNNING,
);
static ERROR_ALREADY_SAME_RATE: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_TIME_RATE_ALREADY_SAME,
    translation::java::COMMANDS_TIME_RATE_ALREADY_SAME,
);

#[derive(Clone, Copy)]
enum Action {
    SetTicks,
    SetTimeMarker,
    Add,
    Pause,
    Resume,
    Rate,
}

#[derive(Clone, Copy)]
enum QueryMode {
    Time,
    GameTime,
    Timeline,
    Repetitions,
    Bedrock,
}

const fn wrap_time(ticks: i64) -> i32 {
    (ticks % 2_147_483_647) as i32
}

fn text(value: &(impl ToString + ?Sized)) -> TextComponent {
    TextComponent::text(value.to_string())
}

/// Bedrock `time query <daytime|day|gametime>`.
fn bedrock_query(context: &CommandContext, level_time: &LevelTime, query: &str) -> i32 {
    let (key, value) = match query {
        "daytime" => (
            translation::bedrock::COMMANDS_TIME_QUERY_DAYTIME,
            level_time.query_daytime(),
        ),
        "day" => (
            translation::bedrock::COMMANDS_TIME_QUERY_DAY,
            level_time.query_day(),
        ),
        _ => (
            translation::bedrock::COMMANDS_TIME_QUERY_GAMETIME,
            level_time.query_gametime(),
        ),
    };
    context.source.send_feedback(
        TextComponent::translate_cross(key, key, [text(&value)]),
        false,
    );
    wrap_time(value)
}

fn is_bedrock(context: &CommandContext) -> bool {
    is_bedrock_source(&context.source)
}

fn is_bedrock_source(source: &crate::command::CommandSource) -> bool {
    source.output.as_player().is_some_and(|player| {
        matches!(
            player.client.as_ref(),
            crate::net::ClientPlatform::Bedrock(_)
        )
    })
}

fn clock_name(context: &CommandContext, has_clock: bool) -> String {
    if has_clock {
        ResourceArgument::get_resource::<&str, _>(context, "clock", WORLD_CLOCK_REGISTRY)
            .map_or_else(|_| DEFAULT_CLOCK.to_string(), |id| (*id).to_string())
    } else {
        DEFAULT_CLOCK.to_string()
    }
}

struct QueryExecutor {
    mode: QueryMode,
    has_clock: bool,
}

impl CommandExecutor for QueryExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let clock_name = clock_name(context, self.has_clock);

        let world = context.source.world();
        let level_time = world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();

        match self.mode {
            QueryMode::GameTime => {
                let game_time = level_time.query_gametime();
                context.source.send_feedback(
                    pumpkin_macros::translate_cross!(
                        translation::java::COMMANDS_TIME_QUERY_GAMETIME,
                        translation::bedrock::COMMANDS_TIME_QUERY_GAMETIME,
                        text(&game_time)
                    ),
                    false,
                );
                Ok(wrap_time(game_time))
            }
            QueryMode::Time => {
                let total_ticks = level_time.time_of_day;
                context.source.send_feedback(
                    pumpkin_macros::translate_cross!(
                        translation::java::COMMANDS_TIME_QUERY_ABSOLUTE,
                        translation::bedrock::COMMANDS_TIME_QUERY_DAYTIME,
                        text(&clock_name),
                        text(&total_ticks)
                    ),
                    false,
                );
                Ok(wrap_time(total_ticks))
            }
            QueryMode::Bedrock => {
                let query = IdentifierArgumentType::get(context, "bedrock_query")?;
                Ok(bedrock_query(context, &level_time, query.path()))
            }
            QueryMode::Timeline | QueryMode::Repetitions => {
                let &(timeline_name, period) = ResourceArgument::get_resource::<
                    (&str, Option<i32>),
                    _,
                >(
                    context, "timeline", TIMELINE_REGISTRY
                )?;
                if is_bedrock(context) {
                    let path = timeline_name.trim_start_matches("minecraft:");
                    return Ok(bedrock_query(context, &level_time, path));
                }
                if clock_name != DEFAULT_CLOCK {
                    return Err(
                        ERROR_WRONG_TIMELINE_FOR_CLOCK.create_without_context_args_slice(&[
                            text(&timeline_name),
                            text(&clock_name),
                        ]),
                    );
                }
                let total_ticks = level_time.time_of_day;
                let (key, value) = if matches!(self.mode, QueryMode::Timeline) {
                    (
                        translation::java::COMMANDS_TIME_QUERY_TIMELINE,
                        period.map_or(total_ticks, |period| total_ticks % i64::from(period)),
                    )
                } else {
                    (
                        translation::java::COMMANDS_TIME_QUERY_TIMELINE_REPETITIONS,
                        period.map_or(0, |period| total_ticks / i64::from(period)),
                    )
                };
                context.source.send_feedback(
                    TextComponent::translate_cross(key, key, [text(&timeline_name), text(&value)]),
                    false,
                );
                Ok(wrap_time(value))
            }
        }
    }
}

struct ActionExecutor {
    action: Action,
    has_clock: bool,
}

impl CommandExecutor for ActionExecutor {
    #[allow(clippy::too_many_lines)]
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let clock_name = clock_name(context, self.has_clock);
        let world = context.source.world();
        let mut guard = world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let (feedback, result) = match self.action {
            Action::SetTicks => {
                let time = TimeArgumentType::get(context, "time")?;
                if guard.time_of_day == i64::from(time) {
                    return Err(ERROR_ALREADY_AT_TIME
                        .create_without_context_args_slice(&[text(&clock_name), text(&time)]));
                }
                guard.set_time(time.into());
                (
                    pumpkin_macros::translate_cross!(
                        translation::java::COMMANDS_TIME_SET_ABSOLUTE,
                        translation::bedrock::COMMANDS_TIME_SET,
                        text(&clock_name),
                        text(&time)
                    ),
                    time,
                )
            }
            Action::SetTimeMarker => {
                let marker = IdentifierArgumentType::get(context, "timemarker")?.to_string();
                let found = TIME_MARKERS
                    .iter()
                    .find(|(id, _)| *id == marker)
                    .filter(|_| clock_name == DEFAULT_CLOCK);
                let Some(&(_, marker_ticks)) = found else {
                    return Err(ERROR_NO_TIME_MARKER_FOUND
                        .create_without_context_args_slice(&[text(&marker), text(&clock_name)]));
                };
                let period = i64::from(DayTimeline::PERIOD_TICKS);
                let in_period = guard.time_of_day % period;
                let marker_ticks = i64::from(marker_ticks);
                if in_period == marker_ticks {
                    return Err(ERROR_ALREADY_AT_TIME_MARKER
                        .create_without_context_args_slice(&[text(&clock_name), text(&marker)]));
                }
                // Vanilla `ClockTimeMarker.resolveTimeToMoveTo`
                let duration = marker_ticks - in_period;
                let next = guard.time_of_day
                    + if duration > 0 {
                        duration
                    } else {
                        period + duration
                    };
                guard.set_time(next);
                (
                    pumpkin_macros::translate_cross!(
                        translation::java::COMMANDS_TIME_SET_TIME_MARKER,
                        translation::bedrock::COMMANDS_TIME_SET,
                        text(&clock_name),
                        text(&marker)
                    ),
                    1,
                )
            }
            Action::Add => {
                let time = TimeArgumentType::get(context, "time")?;
                guard.add_time(time.into());
                let total_ticks = guard.time_of_day;
                (
                    pumpkin_macros::translate_cross!(
                        translation::java::COMMANDS_TIME_SET_ABSOLUTE,
                        translation::bedrock::COMMANDS_TIME_ADDED,
                        text(&clock_name),
                        text(&total_ticks)
                    ),
                    wrap_time(total_ticks),
                )
            }
            Action::Pause | Action::Resume => {
                let paused = matches!(self.action, Action::Pause);
                if guard.paused == paused {
                    let error = if paused {
                        &ERROR_ALREADY_PAUSED
                    } else {
                        &ERROR_ALREADY_RUNNING
                    };
                    return Err(error.create_without_context_args_slice(&[text(&clock_name)]));
                }
                guard.set_paused(paused);
                let feedback = if paused {
                    pumpkin_macros::translate_cross!(
                        translation::java::COMMANDS_TIME_PAUSE,
                        translation::bedrock::COMMANDS_TIME_STOP,
                        text(&clock_name)
                    )
                } else {
                    pumpkin_macros::translate_cross!(
                        translation::java::COMMANDS_TIME_RESUME,
                        translation::bedrock::COMMANDS_TIME_SET,
                        text(&clock_name)
                    )
                };
                (feedback, 1)
            }
            Action::Rate => {
                let rate = FloatArgumentType::get(context, "rate")?;
                // Java's `Float.toString` keeps the `.0` that Rust's `Display` drops
                let rate_text = format!("{rate:?}");
                #[expect(clippy::float_cmp, reason = "vanilla compares the rates exactly")]
                if guard.rate == rate {
                    return Err(ERROR_ALREADY_SAME_RATE.create_without_context_args_slice(&[
                        text(&clock_name),
                        text(&rate_text),
                    ]));
                }
                guard.set_rate(rate);
                (
                    pumpkin_macros::translate_cross!(
                        translation::java::COMMANDS_TIME_RATE,
                        translation::bedrock::COMMANDS_TIME_SET,
                        text(&clock_name),
                        text(&rate_text)
                    ),
                    1,
                )
            }
        };
        let level_time = guard.clone();
        drop(guard);
        level_time.send_time(world);
        context.source.send_feedback(feedback, true);
        Ok(result)
    }
}

macro_rules! build_branches {
    ($builder:expr, $has_clock:expr) => {{
        let set_node = literal("set")
            .then(
                argument("time", TimeArgumentType::new(0)).executes(ActionExecutor {
                    action: Action::SetTicks,
                    has_clock: $has_clock,
                }),
            )
            .then(
                argument("timemarker", IdentifierArgumentType).executes(ActionExecutor {
                    action: Action::SetTimeMarker,
                    has_clock: $has_clock,
                }),
            );

        let add_node = literal("add").then(
            argument("time", TimeArgumentType::new(i32::MIN)).executes(ActionExecutor {
                action: Action::Add,
                has_clock: $has_clock,
            }),
        );

        let pause_node = literal("pause").executes(ActionExecutor {
            action: Action::Pause,
            has_clock: $has_clock,
        });
        let resume_node = literal("resume").executes(ActionExecutor {
            action: Action::Resume,
            has_clock: $has_clock,
        });

        let rate_node = literal("rate").then(
            argument("rate", FloatArgumentType::new(1.0e-5, 1000.0)).executes(ActionExecutor {
                action: Action::Rate,
                has_clock: $has_clock,
            }),
        );

        let mut query_node = literal("query");
        if !$has_clock {
            query_node = query_node.then(literal("gametime").executes(QueryExecutor {
                mode: QueryMode::GameTime,
                has_clock: false,
            }));
        }
        let query_node = query_node
            .then(
                argument("bedrock_query", IdentifierArgumentType)
                    .requires(is_bedrock_source)
                    .executes(QueryExecutor {
                        mode: QueryMode::Bedrock,
                        has_clock: $has_clock,
                    }),
            )
            .then(literal("time").executes(QueryExecutor {
                mode: QueryMode::Time,
                has_clock: $has_clock,
            }))
            .then(
                argument("timeline", TIMELINE_ARGUMENT.clone())
                    .executes(QueryExecutor {
                        mode: QueryMode::Timeline,
                        has_clock: $has_clock,
                    })
                    .then(literal("repetition").executes(QueryExecutor {
                        mode: QueryMode::Repetitions,
                        has_clock: $has_clock,
                    })),
            );

        $builder
            .then(set_node)
            .then(add_node)
            .then(pause_node)
            .then(resume_node)
            .then(rate_node)
            .then(query_node)
    }};
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Two),
    ));

    let of_clock_node = literal("of").then(build_branches!(
        argument("clock", WORLD_CLOCK_ARGUMENT.clone()),
        true
    ));

    let time_cmd = build_branches!(command("time", DESCRIPTION).requires(PERMISSION), false)
        .then(of_clock_node);

    dispatcher.register(time_cmd);
}
