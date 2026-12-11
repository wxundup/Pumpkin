use std::sync::Arc;

use pumpkin_util::PermissionLvl;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};

use crate::command::argument_builder::{ArgumentBuilder, argument, command, literal};
use crate::command::argument_types::core::integer::IntegerArgumentType;
use crate::command::context::command_context::CommandContext;
use crate::command::frame;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{
    CommandExecutor, CommandExecutorResult, RedirectModifier, RedirectModifierResult, Redirection,
};
use crate::command::source::{
    CommandSource as _, ResultValueTaker, ReturnValue, ReturnValueCallable,
};

const DESCRIPTION: &str = "Controls execution flow in functions and sets return values.";
const PERMISSION: &str = "minecraft:command.return";

struct ReturnValueExecutor;

impl CommandExecutor for ReturnValueExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let value = IntegerArgumentType::get(context, "value")?;
        frame::return_value(ReturnValue::Success(value));
        Ok(value)
    }
}

struct ReturnFailExecutor;

impl CommandExecutor for ReturnFailExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        context.source.call_result(ReturnValue::Failure);
        frame::return_value(ReturnValue::Failure);
        Ok(0)
    }

    fn reports_own_result(&self) -> bool {
        true
    }
}

struct OfferToFrame;

impl ReturnValueCallable for OfferToFrame {
    fn call(&self, value: ReturnValue) {
        frame::offer_result(value);
    }
}

/// Vanilla `ReturnFromCommandCustomModifier`.
#[expect(
    clippy::unnecessary_wraps,
    reason = "redirect modifiers return a Result"
)]
fn return_from_command(context: &CommandContext) -> RedirectModifierResult {
    let source = context.source.as_ref().clone();
    if !frame::discard() {
        return Ok(vec![Arc::new(source)]);
    }
    let taker = ResultValueTaker(vec![Arc::new(OfferToFrame)]);
    Ok(vec![Arc::new(source.merge_command_result_taker(&taker))])
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Two),
    ));

    dispatcher.register(
        command("return", DESCRIPTION)
            .requires(PERMISSION)
            .then(argument("value", IntegerArgumentType::any()).executes(ReturnValueExecutor))
            .then(literal("fail").executes(ReturnFailExecutor))
            .then(literal("run").redirect_with_modifier(
                Redirection::Root,
                RedirectModifier::Custom(Arc::new(return_from_command)),
            )),
    );
}
