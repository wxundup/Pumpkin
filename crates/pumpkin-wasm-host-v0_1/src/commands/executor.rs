use std::sync::Arc;

use pumpkin_util::text::{
    TextComponent,
    color::{Color, NamedColor},
};

use crate::pumpkin::plugin::command::{
    CommandError as CommandErrorWit, CommandSender, CommandSuggestions, SuggestionRequest,
};
use pumpkin_core::command::context::command_source::CommandSource;
use pumpkin_core::{
    command::{
        context::command_context::CommandContext,
        errors::error_types::DISPATCHER_PARSE_EXCEPTION,
        node::{CommandExecutor, CommandExecutorResult},
        suggestion::{
            provider::SuggestionProvider,
            suggestions::{Suggestions, SuggestionsBuilder},
        },
    },
    server::Server,
};
use pumpkin_wasm_host_common::{
    args::build_consumed_args_from_context, plugin::WasmPlugin, state::PluginHostState,
};
use wasmtime::component::Resource;

/// Waits for a guest call from the server's synchronous command code.
///
/// The main tick thread runs commands and suggestions outside the async runtime, where
/// `Handle::current` would panic.
fn block_on<T>(server: &Server, future: impl Future<Output = T>) -> T {
    if tokio::runtime::Handle::try_current().is_ok() {
        tokio::task::block_in_place(|| server.runtime.block_on(future))
    } else {
        server.runtime.block_on(future)
    }
}

fn map_command_result(
    state: &mut PluginHostState,
    result: Result<i32, CommandErrorWit>,
) -> CommandExecutorResult {
    match result {
        Ok(value) => Ok(value),
        Err(CommandErrorWit::InvalidConsumption(value)) => Err(DISPATCHER_PARSE_EXCEPTION
            .create_without_context(TextComponent::text(format!(
                "Invalid consumption: {value:?}"
            )))),
        Err(CommandErrorWit::InvalidRequirement) => Err(DISPATCHER_PARSE_EXCEPTION
            .create_without_context(TextComponent::text("Invalid requirement"))),
        Err(CommandErrorWit::PermissionDenied) => Err(DISPATCHER_PARSE_EXCEPTION
            .create_without_context(TextComponent::text("Permission denied"))),
        Err(CommandErrorWit::CommandFailed(resource)) => Err(DISPATCHER_PARSE_EXCEPTION
            .create_without_context(
                state
                    .take(resource)
                    .expect("todo: make this method return a result"),
            )),
    }
}

pub struct WasmCommandExecutor {
    pub handler_id: u32,
    pub plugin: Arc<WasmPlugin>,
    pub server: Arc<Server>,
}

impl CommandExecutor for WasmCommandExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let sender = context.source.output.clone();
        let server = self.server.clone();
        let consumed_args = build_consumed_args_from_context(context);
        let handler_id = self.handler_id;
        let function = {
            let plugin = self.plugin.instance::<crate::Plugin>();
            plugin.func_handle_command()
        };

        block_on(&self.server, async {
            self.plugin
                .store
                .call_guest(move |mut guest| {
                    Box::pin(async move {
                        let (sender_resource, server_resource, args_resource) =
                            guest.with(|mut store| {
                                let sender_resource = store.data_mut().add(sender)?;
                                let server_resource = match store.data_mut().add(server) {
                                    Ok(resource) => resource,
                                    Err(error) => {
                                        store.data_mut().discard(sender_resource);
                                        return Err(error);
                                    }
                                };
                                let args_resource = match store.data_mut().add(consumed_args) {
                                    Ok(resource) => resource,
                                    Err(error) => {
                                        store.data_mut().discard(sender_resource);
                                        store.data_mut().discard(server_resource);
                                        return Err(error);
                                    }
                                };
                                Ok::<_, wasmtime::Error>((
                                    sender_resource,
                                    server_resource,
                                    args_resource,
                                ))
                            })?;

                        let result = guest
                            .call(
                                function,
                                (handler_id, sender_resource, server_resource, args_resource),
                            )
                            .await;

                        guest.with(|mut store| {
                            result.map(|(result,)| map_command_result(store.data_mut(), result))
                        })
                    })
                })
                .await
                .map_err(|error| {
                    DISPATCHER_PARSE_EXCEPTION.create_without_context(
                        TextComponent::text(format!(
                            "Wasm command failed with following error: {error}"
                        ))
                        .color(Color::Named(NamedColor::Red)),
                    )
                })?
        })
    }
}

pub struct WasmCommandSuggestionProvider {
    pub handler_id: u32,
    pub plugin: Arc<WasmPlugin>,
    pub server: Arc<Server>,
}

impl SuggestionProvider for WasmCommandSuggestionProvider {
    fn suggest(&self, context: &CommandContext, builder: SuggestionsBuilder) -> Suggestions {
        let sender = context.source.output.clone();
        let server = self.server.clone();
        let input = context.input.clone();
        let request = SuggestionRequest {
            input: input.clone(),
            cursor: input.len().try_into().unwrap_or(u32::MAX),
            start: builder.start.try_into().unwrap_or(u32::MAX),
            remaining: builder.remaining().to_string(),
        };
        let handler_id = self.handler_id;
        let function = {
            let plugin = self.plugin.instance::<crate::Plugin>();
            *plugin.func_handle_command_suggestion().func()
        };

        block_on(&self.server, async {
            match self
                .plugin
                .store
                .call_guest(move |mut guest| {
                    Box::pin(async move {
                        let (sender_resource, server_resource) = guest.with(|mut store| {
                            let sender_resource = store.data_mut().add(sender)?;
                            let server_resource = match store.data_mut().add(server) {
                                Ok(resource) => resource,
                                Err(error) => {
                                    store.data_mut().discard(sender_resource);
                                    return Err(error);
                                }
                            };
                            Ok::<_, wasmtime::Error>((sender_resource, server_resource))
                        })?;
                        let response = guest
                            .call_func::<(
                                u32,
                                Resource<CommandSender>,
                                Resource<crate::pumpkin::plugin::server::Server>,
                                SuggestionRequest,
                            ), (CommandSuggestions,)>(
                                function,
                                (handler_id, sender_resource, server_resource, request),
                            )
                            .await
                            .map(|(response,)| response);
                        guest.with(|mut store| {
                            response.map(|response| {
                                let mut builder = builder;
                                for suggestion in response.values {
                                    if let Some(tooltip) = suggestion.tooltip {
                                        let text = store
                                            .data_mut()
                                            .take(tooltip)
                                            .expect("Invalid text component");
                                        builder =
                                            builder.suggest_with_tooltip(suggestion.value, text);
                                    } else {
                                        builder = builder.suggest(suggestion.value);
                                    }
                                }
                                builder.build()
                            })
                        })
                    })
                })
                .await
            {
                Ok(suggestions) => suggestions,
                Err(error) => {
                    tracing::error!("Wasm command suggestion failed: {error}");
                    Suggestions::empty()
                }
            }
        })
    }
}

/// A node requirement that asks the plugin's `handle-command-requirement` export.
///
/// The server evaluates requirements while it parses a command and while it builds a player's
/// command tree, so the guest handler should only read state.
pub fn guest_requirement(
    state: &PluginHostState,
    handler_id: u32,
) -> wasmtime::Result<impl Fn(&CommandSource) -> bool + Send + Sync + 'static> {
    let plugin = state
        .plugin
        .as_ref()
        .and_then(std::sync::Weak::upgrade)
        .ok_or_else(|| wasmtime::Error::msg("Plugin dropped"))?;
    let server = state
        .server
        .clone()
        .ok_or_else(|| wasmtime::Error::msg("Server not initialized"))?;
    // The command tree outlives the plugin, so it must not keep the plugin alive.
    let plugin = Arc::downgrade(&plugin);

    Ok(move |source: &CommandSource| {
        let Some(plugin) = plugin.upgrade() else {
            return false;
        };
        let Some(function) = plugin
            .instance::<crate::Plugin>()
            .handle_command_requirement
        else {
            tracing::error!(
                handler_id,
                "Plugin does not export `handle-command-requirement`"
            );
            return false;
        };
        let sender = source.output.clone();
        let guest_server = server.clone();
        let call = plugin.store.call_guest(move |mut guest| {
            Box::pin(async move {
                let (sender, guest_server) = guest.with(|mut store| {
                    let sender = store.data_mut().add(sender)?;
                    match store.data_mut().add(guest_server) {
                        Ok(guest_server) => Ok::<_, wasmtime::Error>((sender, guest_server)),
                        Err(error) => {
                            store.data_mut().discard(sender);
                            Err(error)
                        }
                    }
                })?;
                let (allowed,) = guest
                    .call_func::<(
                        u32,
                        Resource<CommandSender>,
                        Resource<crate::pumpkin::plugin::server::Server>,
                    ), (bool,)>(function, (handler_id, sender, guest_server))
                    .await?;
                Ok(allowed)
            })
        });
        block_on(&server, call).unwrap_or_else(|error| {
            tracing::error!(handler_id, %error, "Wasm command requirement failed");
            false
        })
    })
}
