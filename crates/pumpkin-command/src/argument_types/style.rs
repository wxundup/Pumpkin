use pumpkin_data::translation::java::ARGUMENT_STYLE_INVALID;
use pumpkin_util::text::TextComponent;
use pumpkin_util::text::style::Style;

use crate::argument_types::argument_type::{ArgumentType, JavaClientArgumentType};
use crate::context::command_context::CommandContext;
use crate::errors::command_syntax_error::CommandSyntaxError;
use crate::errors::error_types::CommandErrorType;
use crate::snbt::SnbtParser;
use crate::string_reader::StringReader;
use crate::suggestion::suggestions::{Suggestions, SuggestionsBuilder};

pub const INVALID_STYLE_ERROR_TYPE: CommandErrorType<1> =
    CommandErrorType::new(ARGUMENT_STYLE_INVALID, ARGUMENT_STYLE_INVALID);

/// Vanilla `StyleArgument`: SNBT decoded as a `Style`.
pub struct StyleArgumentType;

impl<S: crate::source::CommandSource> ArgumentType<S> for StyleArgumentType {
    type Item = Style;

    fn parse(&self, reader: &mut StringReader) -> Result<Self::Item, CommandSyntaxError> {
        let tag = SnbtParser::parse_for_commands(reader)?;
        Style::from_nbt(&tag).map_err(|message| {
            INVALID_STYLE_ERROR_TYPE.create(reader, TextComponent::text(message))
        })
    }

    fn client_side_parser(&'_ self) -> JavaClientArgumentType {
        JavaClientArgumentType::Style
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<S>,
        builder: SuggestionsBuilder,
    ) -> Suggestions {
        SnbtParser::parse_for_suggestions(builder)
    }

    fn examples(&self) -> Vec<String> {
        examples!("{bold: true}", "{color: 'red'}", "{}")
    }
}

impl StyleArgumentType {
    pub fn get<S: crate::source::CommandSource>(
        context: &CommandContext<S>,
        name: &str,
    ) -> Result<Style, CommandSyntaxError> {
        context.get_argument::<Style>(name).cloned()
    }
}
