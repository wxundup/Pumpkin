use pumpkin_data::translation;
use pumpkin_util::PermissionLvl;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::TextComponent;

use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;

use crate::command::CommandSource;
use crate::command::argument_builder::{ArgumentBuilder, argument, command, literal};
use crate::command::argument_types::function::FunctionArgumentType;
use crate::command::argument_types::nbt::NbtCompoundArgumentType;
use crate::command::argument_types::nbt_path::{NbtPath, NbtPathArgumentType};
use crate::command::commands::data::{DataAccessor, TargetKind, get_single_tag, make_target_arg};
use crate::command::context::command_context::CommandContext;
use crate::command::errors::command_syntax_error::CommandSyntaxError;
use crate::command::errors::error_types::{CommandErrorType, LiteralCommandErrorType};
use crate::command::frame;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use crate::command::source::{CommandSource as _, ResultValueTaker, ReturnValue};
use crate::command::suggestion::provider::{SuggestionProvider, SuggestionProviderResult};
use crate::command::suggestion::suggestions::SuggestionsBuilder;
use crate::data::datapack::{FunctionRunError, ResolvedFunction, function_loader};

const DESCRIPTION: &str = "Runs commands found in the corresponding function files.";
const PERMISSION: &str = "minecraft:command.function";

pub(super) static ERROR_UNKNOWN_FUNCTION: CommandErrorType<1> = CommandErrorType::new(
    translation::java::ARGUMENTS_FUNCTION_UNKNOWN,
    translation::java::ARGUMENTS_FUNCTION_UNKNOWN,
);

static ERROR_NO_FUNCTIONS: CommandErrorType<1> = CommandErrorType::new(
    translation::java::COMMANDS_FUNCTION_SCHEDULED_NO_FUNCTIONS,
    translation::java::COMMANDS_FUNCTION_SCHEDULED_NO_FUNCTIONS,
);

static ERROR_INSTANTIATION_FAILURE: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_FUNCTION_INSTANTIATIONFAILURE,
    translation::java::COMMANDS_FUNCTION_INSTANTIATIONFAILURE,
);

static ERROR_ARGUMENT_NOT_COMPOUND: CommandErrorType<1> = CommandErrorType::new(
    translation::java::COMMANDS_FUNCTION_ERROR_ARGUMENT_NOT_COMPOUND,
    translation::java::COMMANDS_FUNCTION_ERROR_ARGUMENT_NOT_COMPOUND,
);

static ERROR_CHAIN_LIMIT_EXCEEDED: LiteralCommandErrorType =
    LiteralCommandErrorType::new("Maximum number of nested function calls reached");

static ERROR_COMMAND_CHAIN_LIMIT_EXCEEDED: LiteralCommandErrorType =
    LiteralCommandErrorType::new("Maximum number of commands in a function chain reached");

pub(super) struct FunctionSuggestionProvider;

impl SuggestionProvider for FunctionSuggestionProvider {
    fn suggest(
        &self,
        context: &CommandContext,
        mut builder: SuggestionsBuilder,
    ) -> SuggestionProviderResult {
        let server = context.server();
        let function_names = server.datapack_manager.get_function_names();
        for name in function_names {
            builder = builder.suggest(name);
        }
        builder.build()
    }
}

#[derive(Clone, Copy)]
enum Arguments {
    None,
    Compound,
    With(TargetKind, bool),
}

/// Vanilla `FunctionCommand.getArgumentTag`.
fn argument_tag(
    path: &NbtPath,
    accessor: &dyn DataAccessor,
) -> Result<NbtCompound, CommandSyntaxError> {
    match get_single_tag(path, accessor)? {
        NbtTag::Compound(compound) => Ok(compound),
        tag => Err(
            ERROR_ARGUMENT_NOT_COMPOUND.create_without_context(TextComponent::text(match tag {
                NbtTag::End => "END",
                NbtTag::Byte(_) => "BYTE",
                NbtTag::Short(_) => "SHORT",
                NbtTag::Int(_) => "INT",
                NbtTag::Long(_) => "LONG",
                NbtTag::Float(_) => "FLOAT",
                NbtTag::Double(_) => "DOUBLE",
                NbtTag::ByteArray(_) => "BYTE[]",
                NbtTag::String(_) => "STRING",
                NbtTag::List(_) => "LIST",
                NbtTag::Compound(_) => "COMPOUND",
                NbtTag::IntArray(_) => "INT[]",
                NbtTag::LongArray(_) => "LONG[]",
            })),
        ),
    }
}

impl Arguments {
    fn read(self, context: &CommandContext) -> Result<Option<NbtCompound>, CommandSyntaxError> {
        Ok(match self {
            Self::None => None,
            Self::Compound => Some(NbtCompoundArgumentType::get(context, "arguments")?.clone()),
            Self::With(kind, has_path) => {
                let accessor = kind.access(context, "source")?;
                Some(if has_path {
                    argument_tag(context.get_argument::<NbtPath>("path")?, accessor.as_ref())?
                } else {
                    accessor.get_data()?
                })
            }
        })
    }
}

// The message helpers keep their text components off the stack of the recursive executor.
fn send_scheduled(context: &CommandContext, functions: &[ResolvedFunction]) {
    let mut ids: Vec<_> = functions
        .iter()
        .map(|(id, _)| TextComponent::text(id.clone()))
        .collect();
    let message = if ids.len() == 1 {
        TextComponent::translate_cross(
            translation::java::COMMANDS_FUNCTION_SCHEDULED_SINGLE,
            translation::java::COMMANDS_FUNCTION_SCHEDULED_SINGLE,
            [ids.remove(0)],
        )
    } else {
        TextComponent::translate_cross(
            translation::java::COMMANDS_FUNCTION_SCHEDULED_MULTIPLE,
            translation::java::COMMANDS_FUNCTION_SCHEDULED_MULTIPLE,
            [TextComponent::join_with_comma(ids)],
        )
    };
    context.source.send_feedback(message, true);
}

fn send_result(context: &CommandContext, id: &str, result: i32) {
    context.source.send_feedback(
        TextComponent::translate_cross(
            translation::java::COMMANDS_FUNCTION_RESULT,
            translation::java::COMMANDS_FUNCTION_RESULT,
            [
                TextComponent::text(id.to_string()),
                TextComponent::text(result.to_string()),
            ],
        ),
        true,
    );
}

struct FunctionExecutor(Arguments);

struct FunctionCall {
    functions: Vec<ResolvedFunction>,
    instantiation_error: Option<CommandSyntaxError>,
    source: CommandSource,
}

impl FunctionExecutor {
    /// Everything vanilla's `FunctionCustomExecutor` does before the calls run. It lives outside
    /// `execute` so its temporaries don't sit in the stack frame of every nested call.
    fn prepare(&self, context: &CommandContext) -> Result<Box<FunctionCall>, CommandSyntaxError> {
        let name = FunctionArgumentType::get(context, "name")?;
        let functions = context
            .server()
            .datapack_manager
            .resolve_functions(name)
            .map_err(|_| {
                ERROR_UNKNOWN_FUNCTION.create_without_context(TextComponent::text(name.to_string()))
            })?;
        if functions.is_empty() {
            return Err(
                ERROR_NO_FUNCTIONS.create_without_context(TextComponent::text(
                    name.trim_start_matches('#').to_string(),
                )),
            );
        }
        let arguments = self.0.read(context)?;
        send_scheduled(context, &functions);

        // Vanilla queues each function as it instantiates it, so a failure still runs the ones
        // before it.
        let mut instantiated = Vec::with_capacity(functions.len());
        let mut instantiation_error = None;
        for (id, lines) in functions {
            match function_loader::instantiate(&id, &lines, arguments.as_ref()) {
                Ok(lines) => instantiated.push((id, lines)),
                Err(reason) => {
                    instantiation_error = Some(
                        ERROR_INSTANTIATION_FAILURE
                            .create_without_context(TextComponent::text(id), reason),
                    );
                    break;
                }
            }
        }
        Ok(Box::new(FunctionCall {
            functions: instantiated,
            instantiation_error,
            source: context
                .source
                .as_ref()
                .clone()
                .with_silent()
                .with_command_result_taker(ResultValueTaker::new()),
        }))
    }
}

fn chain_limit_error(error: &FunctionRunError) -> CommandSyntaxError {
    match error {
        FunctionRunError::CommandChainLimitExceeded => {
            ERROR_COMMAND_CHAIN_LIMIT_EXCEEDED.create_without_context()
        }
        _ => ERROR_CHAIN_LIMIT_EXCEEDED.create_without_context(),
    }
}

impl CommandExecutor for FunctionExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let call = self.prepare(context)?;
        let server = context.server();
        // Under `return run` the first function that returns ends the calling function too.
        let returning = frame::is_discarded();
        let single = call.functions.len() == 1 && call.instantiation_error.is_none();
        let mut sum = None;
        for (id, lines) in &call.functions {
            let returned =
                match server
                    .datapack_manager
                    .call_function(server, &call.source, lines, &mut 0)
                {
                    Ok(returned) => returned,
                    Err(error) => return Err(chain_limit_error(&error)),
                };
            let Some(value) = returned else {
                continue;
            };
            let result = match value {
                ReturnValue::Success(result) => result,
                ReturnValue::Failure => 0,
            };
            send_result(context, id, result);
            if single || returning {
                context.source.call_result(value);
            } else {
                *sum.get_or_insert(0) += result;
            }
            if returning {
                break;
            }
        }
        if let Some(sum) = sum {
            context.source.call_result(ReturnValue::Success(sum));
        }
        call.instantiation_error.map_or(Ok(0), Err)
    }

    fn reports_own_result(&self) -> bool {
        true
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Two),
    ));

    let mut sources = literal("with");
    for (kind, name) in [
        (TargetKind::Entity, "entity"),
        (TargetKind::Block, "block"),
        (TargetKind::Storage, "storage"),
    ] {
        sources = sources.then(
            literal(name).then(
                make_target_arg(kind, "source")
                    .executes(FunctionExecutor(Arguments::With(kind, false)))
                    .then(
                        argument("path", NbtPathArgumentType)
                            .executes(FunctionExecutor(Arguments::With(kind, true))),
                    ),
            ),
        );
    }

    dispatcher.register(
        command("function", DESCRIPTION).requires(PERMISSION).then(
            argument("name", FunctionArgumentType)
                .suggests(FunctionSuggestionProvider)
                .executes(FunctionExecutor(Arguments::None))
                .then(
                    argument("arguments", NbtCompoundArgumentType)
                        .executes(FunctionExecutor(Arguments::Compound)),
                )
                .then(sources),
        ),
    );
}
