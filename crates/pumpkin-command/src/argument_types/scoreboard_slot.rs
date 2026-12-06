use pumpkin_data::scoreboard::ScoreboardDisplaySlot;
use pumpkin_data::translation::java::ARGUMENT_SCOREBOARDDISPLAYSLOT_INVALID;
use pumpkin_util::text::TextComponent;

use crate::argument_types::argument_type::{ArgumentType, JavaClientArgumentType};
use crate::context::command_context::CommandContext;
use crate::errors::command_syntax_error::CommandSyntaxError;
use crate::errors::error_types::CommandErrorType;
use crate::string_reader::StringReader;
use crate::suggestion::suggestions::{Suggestions, SuggestionsBuilder};

pub const INVALID_VALUE_ERROR_TYPE: CommandErrorType<1> = CommandErrorType::new(
    ARGUMENT_SCOREBOARDDISPLAYSLOT_INVALID,
    ARGUMENT_SCOREBOARDDISPLAYSLOT_INVALID,
);

/// Vanilla `DisplaySlot` serialized names, in id order.
pub const DISPLAY_SLOTS: [(&str, ScoreboardDisplaySlot); 19] = [
    ("list", ScoreboardDisplaySlot::List),
    ("sidebar", ScoreboardDisplaySlot::Sidebar),
    ("below_name", ScoreboardDisplaySlot::BelowName),
    ("sidebar.team.black", ScoreboardDisplaySlot::TeamBlack),
    (
        "sidebar.team.dark_blue",
        ScoreboardDisplaySlot::TeamDarkBlue,
    ),
    (
        "sidebar.team.dark_green",
        ScoreboardDisplaySlot::TeamDarkGreen,
    ),
    (
        "sidebar.team.dark_aqua",
        ScoreboardDisplaySlot::TeamDarkAqua,
    ),
    ("sidebar.team.dark_red", ScoreboardDisplaySlot::TeamDarkRed),
    (
        "sidebar.team.dark_purple",
        ScoreboardDisplaySlot::TeamDarkPurple,
    ),
    ("sidebar.team.gold", ScoreboardDisplaySlot::TeamGold),
    ("sidebar.team.gray", ScoreboardDisplaySlot::TeamGray),
    (
        "sidebar.team.dark_gray",
        ScoreboardDisplaySlot::TeamDarkGray,
    ),
    ("sidebar.team.blue", ScoreboardDisplaySlot::TeamBlue),
    ("sidebar.team.green", ScoreboardDisplaySlot::TeamGreen),
    ("sidebar.team.aqua", ScoreboardDisplaySlot::TeamAqua),
    ("sidebar.team.red", ScoreboardDisplaySlot::TeamRed),
    (
        "sidebar.team.light_purple",
        ScoreboardDisplaySlot::TeamLightPurple,
    ),
    ("sidebar.team.yellow", ScoreboardDisplaySlot::TeamYellow),
    ("sidebar.team.white", ScoreboardDisplaySlot::TeamWhite),
];

/// Vanilla `DisplaySlot.getSerializedName`.
#[must_use]
pub fn display_slot_name(slot: ScoreboardDisplaySlot) -> &'static str {
    DISPLAY_SLOTS
        .iter()
        .find(|(_, s)| *s == slot)
        .map_or("list", |(name, _)| name)
}

/// Vanilla `ScoreboardSlotArgument`.
pub struct ScoreboardSlotArgumentType;

impl<S: crate::source::CommandSource> ArgumentType<S> for ScoreboardSlotArgumentType {
    type Item = ScoreboardDisplaySlot;

    fn parse(&self, reader: &mut StringReader) -> Result<Self::Item, CommandSyntaxError> {
        let name = reader.read_unquoted_string();
        DISPLAY_SLOTS
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, slot)| *slot)
            .ok_or_else(|| INVALID_VALUE_ERROR_TYPE.create(reader, TextComponent::text(name)))
    }

    fn client_side_parser(&'_ self) -> JavaClientArgumentType {
        JavaClientArgumentType::ScoreboardSlot
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<S>,
        builder: SuggestionsBuilder,
    ) -> Suggestions {
        builder
            .filter_and_suggest_iter(DISPLAY_SLOTS.iter().map(|(name, _)| (*name).to_owned()))
            .build()
    }

    fn examples(&self) -> Vec<String> {
        examples!("sidebar", "foo.bar")
    }
}

impl_copy_get!(ScoreboardSlotArgumentType, ScoreboardDisplaySlot);
