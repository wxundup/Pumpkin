//! Vanilla `ComponentUtils.resolve`: fills in selector, score and NBT components for a command source.

use std::borrow::Cow;
use std::cell::Cell;
use std::sync::Arc;

use pumpkin_protocol::NumberFormat;
use pumpkin_util::identifier::Identifier;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::text::hover::HoverEvent;
use pumpkin_util::text::style::Style;
use pumpkin_util::text::{NbtSource, ScoreContent, TextComponent, TextComponentBase, TextContent};
use tracing::warn;

use crate::command::CommandSource;
use crate::command::argument_types::argument_type::ArgumentType;
use crate::command::argument_types::component::ComponentArgumentType;
use crate::command::argument_types::coordinates::block_pos::BlockPosArgumentType;
use crate::command::argument_types::entity::NOT_SINGLE_ENTITY_ERROR_TYPE;
use crate::command::argument_types::entity_selector::EntitySelector;
use crate::command::argument_types::entity_selector::parser::EntitySelectorParser;
use crate::command::argument_types::nbt_path::NbtPathArgumentType;
use crate::command::commands::data::{
    BlockDataAccessor, DataAccessor, EntityDataAccessor, StorageDataAccessor, snbt_colorful_display,
};
use crate::command::context::command_context::CommandContext;
use crate::command::errors::command_syntax_error::CommandSyntaxError;
use crate::command::string_reader::StringReader;
use crate::entity::EntityBase;

const DEPTH_LIMIT: usize = 100;
const RESOLVED_COMPONENT_LIMIT: usize = 65536;

/// Vanilla `ResolutionContext`.
struct ResolutionContext<'a> {
    source: &'a CommandSource,
    default_scoreboard_entity: Option<Arc<dyn EntityBase>>,
    resolved_component_count: Cell<usize>,
}

/// Vanilla `ComponentArgument.getResolvedComponent`.
pub fn get_resolved_component(
    context: &CommandContext,
    name: &str,
) -> Result<TextComponent, CommandSyntaxError> {
    resolve(&context.source, &ComponentArgumentType::get(context, name)?)
}

/// Vanilla `ComponentUtils.resolve` with the source's entity for `*` scores.
pub fn resolve(
    source: &CommandSource,
    component: &TextComponent,
) -> Result<TextComponent, CommandSyntaxError> {
    resolve_for_entity(source, component, source.entity.clone())
}

/// [`resolve`] with `*` scores read for `entity` instead of the source's entity.
pub fn resolve_for_entity(
    source: &CommandSource,
    component: &TextComponent,
    entity: Option<Arc<dyn EntityBase>>,
) -> Result<TextComponent, CommandSyntaxError> {
    let context = ResolutionContext {
        source,
        default_scoreboard_entity: entity,
        resolved_component_count: Cell::new(0),
    };
    resolve_base(&context, &component.0, 0).map(TextComponent)
}

fn resolve_base(
    context: &ResolutionContext,
    component: &TextComponentBase,
    depth: usize,
) -> Result<TextComponentBase, CommandSyntaxError> {
    if depth > DEPTH_LIMIT {
        return Ok(component.clone());
    }
    let mut result = resolve_contents(context, &component.content, depth + 1)?;
    for sibling in &component.extra {
        result
            .extra
            .push(resolve_base(context, sibling, depth + 1)?);
    }
    let style = resolve_style(context, &component.style, depth)?;
    *result.style = apply_style(style, &result.style);
    Ok(result)
}

fn resolve_style(
    context: &ResolutionContext,
    style: &Style,
    depth: usize,
) -> Result<Style, CommandSyntaxError> {
    let mut style = style.clone();
    if let Some(HoverEvent::ShowText { value }) = &mut style.hover_event {
        for text in value {
            *text = resolve_base(context, text, depth + 1)?;
        }
    }
    Ok(style)
}

/// Vanilla `Style.applyTo`.
fn apply_style(style: Style, base: &Style) -> Style {
    let base = base.clone();
    Style {
        color: style.color.or(base.color),
        bold: style.bold.or(base.bold),
        italic: style.italic.or(base.italic),
        underlined: style.underlined.or(base.underlined),
        strikethrough: style.strikethrough.or(base.strikethrough),
        obfuscated: style.obfuscated.or(base.obfuscated),
        insertion: style.insertion.or(base.insertion),
        click_event: style.click_event.or(base.click_event),
        hover_event: style.hover_event.or(base.hover_event),
        font: style.font.or(base.font),
        shadow_color: style.shadow_color.or(base.shadow_color),
    }
}

fn of_content(content: TextContent) -> TextComponentBase {
    TextComponentBase {
        content: Box::new(content),
        style: Box::default(),
        extra: Vec::new(),
    }
}

fn empty() -> TextComponentBase {
    TextComponent::empty().0
}

fn resolve_contents(
    context: &ResolutionContext,
    content: &TextContent,
    depth: usize,
) -> Result<TextComponentBase, CommandSyntaxError> {
    match content {
        TextContent::Translate {
            translate,
            bedrock_translate,
            with,
        } => Ok(of_content(TextContent::Translate {
            translate: translate.clone(),
            bedrock_translate: bedrock_translate.clone(),
            with: with
                .iter()
                .map(|argument| resolve_base(context, argument, depth))
                .collect::<Result<_, _>>()?,
        })),
        TextContent::EntityNames {
            selector,
            separator,
        } => resolve_selector(context, selector, separator.as_deref()),
        TextContent::Score { score } => resolve_score(context, score),
        TextContent::Nbt {
            nbt,
            interpret,
            plain,
            separator,
            source,
        } => resolve_nbt(
            context,
            nbt,
            *interpret,
            *plain,
            separator.as_deref(),
            source,
            depth,
        ),
        content => Ok(of_content(content.clone())),
    }
}

/// Vanilla `ComponentUtils.formatList`.
fn format_list(
    mut values: Vec<TextComponentBase>,
    separator: &TextComponentBase,
) -> TextComponentBase {
    if values.len() <= 1 {
        return values.pop().unwrap_or_else(empty);
    }
    let mut result = empty();
    for (index, value) in values.into_iter().enumerate() {
        if index > 0 {
            result.extra.push(separator.clone());
        }
        result.extra.push(value);
    }
    result
}

/// Vanilla `EntitySelector.COMPILABLE_CODEC`.
fn parse_selector(input: &str) -> Result<EntitySelector, CommandSyntaxError> {
    let mut reader = StringReader::new(input);
    let selector = EntitySelectorParser::new(&mut reader, true).parse_and_consume()?;
    if reader.peek().is_some() {
        return Err(
            crate::command::errors::error_types::DISPATCHER_UNKNOWN_ARGUMENT.create(&reader),
        );
    }
    Ok(selector)
}

/// Vanilla `SelectorContents.resolve`.
fn resolve_selector(
    context: &ResolutionContext,
    selector: &str,
    separator: Option<&str>,
) -> Result<TextComponentBase, CommandSyntaxError> {
    let entities = parse_selector(selector)?.find_entities(context.source)?;
    let separator = separator.map_or_else(
        || {
            TextComponent::text(", ")
                .color_named(pumpkin_util::text::color::NamedColor::Gray)
                .0
        },
        |separator| TextComponent::text(separator.to_owned()).0,
    );
    Ok(format_list(
        entities
            .iter()
            .map(|entity| entity.get_display_name().0)
            .collect(),
        &separator,
    ))
}

/// Vanilla `ScoreContents.resolve`.
fn resolve_score(
    context: &ResolutionContext,
    score: &ScoreContent,
) -> Result<TextComponentBase, CommandSyntaxError> {
    let holder = match parse_selector(&score.name) {
        Ok(selector) => {
            let mut entities = selector.find_entities(context.source)?;
            if entities.len() > 1 {
                return Err(NOT_SINGLE_ENTITY_ERROR_TYPE.create_without_context());
            }
            entities.pop().map_or_else(
                || score.name.to_string(),
                |entity| entity.get_scoreboard_name(),
            )
        }
        Err(_) => match &context.default_scoreboard_entity {
            Some(entity) if score.name == "*" => entity.get_scoreboard_name(),
            _ => score.name.to_string(),
        },
    };
    let Some(server) = context.source.server.as_ref() else {
        return Ok(empty());
    };
    let scoreboard = server
        .scoreboard
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(objective) = scoreboard.get_objective(&score.objective) else {
        return Ok(empty());
    };
    let Some(info) = scoreboard.get_score(&holder, &score.objective) else {
        return Ok(empty());
    };
    let value = info.value.0.to_string();
    Ok(
        match info
            .number_format
            .as_ref()
            .or(objective.number_format.as_ref())
        {
            Some(NumberFormat::Blank) => empty(),
            Some(NumberFormat::Fixed(text)) => text.0.clone(),
            Some(NumberFormat::Styled(style)) => TextComponentBase {
                style: Box::new(style.clone()),
                ..TextComponent::text(value).0
            },
            None => TextComponent::text(value).0,
        },
    )
}

/// Vanilla `NbtContents.resolve`.
fn resolve_nbt(
    context: &ResolutionContext,
    path: &str,
    interpret: bool,
    plain: bool,
    separator: Option<&TextComponentBase>,
    source: &NbtSource,
    depth: usize,
) -> Result<TextComponentBase, CommandSyntaxError> {
    let count = context.resolved_component_count.get();
    if count > RESOLVED_COMPONENT_LIMIT {
        return Ok(empty());
    }
    context.resolved_component_count.set(count + 1);

    let mut reader = StringReader::new(path);
    let path = ArgumentType::<CommandSource>::parse(&NbtPathArgumentType, &mut reader)?;
    let elements: Vec<_> = data_sources(context.source, source)?
        .into_iter()
        .flat_map(|data| {
            path.get(&pumpkin_nbt::tag::NbtTag::Compound(data))
                .unwrap_or_default()
        })
        .collect();
    let separator = match separator {
        Some(separator) => resolve_base(context, separator, depth)?,
        None => TextComponent::text(", ").0,
    };

    let mut components = Vec::new();
    for tag in &elements {
        if interpret {
            match TextComponent::try_from_nbt(tag) {
                Ok(component) => components.push(resolve_base(context, &component.0, depth)?),
                Err(error) => warn!("Failed to parse component: {tag}: {error}"),
            }
        } else {
            let rich = snbt_colorful_display(tag, 0);
            components.push(if plain {
                TextComponent::text(rich.get_text()).0
            } else {
                rich.0
            });
        }
    }
    let mut components = components.into_iter();
    let Some(mut result) = components.next() else {
        return Ok(empty());
    };
    for component in components {
        result.extra.push(separator.clone());
        result.extra.push(component);
    }
    Ok(result)
}

/// Vanilla `DataSource.getData`.
fn data_sources(
    source: &CommandSource,
    data_source: &NbtSource,
) -> Result<Vec<pumpkin_nbt::compound::NbtCompound>, CommandSyntaxError> {
    match data_source {
        NbtSource::Entity { entity } => parse_selector(entity)?
            .find_entities(source)?
            .into_iter()
            .map(|entity| EntityDataAccessor::new(entity).get_data())
            .collect(),
        NbtSource::Block { block } => {
            let mut reader = StringReader::new(block.as_ref());
            let coordinates =
                ArgumentType::<CommandSource>::parse(&BlockPosArgumentType, &mut reader)?;
            let pos = BlockPos::floored_v(coordinates.resolve(source));
            let Some(world) = source.world.clone() else {
                return Ok(Vec::new());
            };
            Ok(BlockDataAccessor::new(pos, world)
                .and_then(|accessor| accessor.get_data())
                .into_iter()
                .collect())
        }
        NbtSource::Storage { storage } => {
            let (Some(server), Ok(id)) = (
                source.server.clone(),
                Identifier::try_from(Cow::as_ref(storage)),
            ) else {
                return Ok(Vec::new());
            };
            StorageDataAccessor::new(id, server)
                .get_data()
                .map(|data| vec![data])
        }
    }
}
