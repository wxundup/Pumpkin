use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::{
    AttributeModifiersImpl, BundleContentsImpl, ContainerImpl, CustomDataImpl, DamageImpl,
    DataComponentImpl, EnchantmentsImpl, FireworkExplosionImpl, FireworkExplosionShape,
    FireworksImpl, JukeboxPlayableImpl, MaxDamageImpl, Operation, PotionContentsImpl,
    StoredEnchantmentsImpl, TrimImpl, VillagerVariantImpl, WritableBookContentImpl,
    WrittenBookContentImpl, attribute_from_name, read_data, slot_from_name,
};
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::jukebox_song::JukeboxSong;
use pumpkin_data::potion::Potion;
use pumpkin_data::tag::{RegistryKey, get_tag_ids, get_tag_values};
use pumpkin_data::trim_material::TrimMaterial;
use pumpkin_data::trim_pattern::TrimPattern;
use pumpkin_data::villager::VillagerType;
use pumpkin_data::{AttributeModifierSlot, Enchantment, translation};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::identifier::Identifier;
use pumpkin_util::math::bounds::{Bounds, DoubleBounds, IntBounds};
use pumpkin_util::text::TextComponent;

use crate::argument_types::argument_type::{ArgumentType, JavaClientArgumentType};
use crate::argument_types::nbt_path::compare_nbt;
use crate::argument_types::particle::{
    Decoded, as_map, double, either, identifier, int, java_string, list_of, optional,
    registry_entry, required,
};
use crate::context::command_context::CommandContext;
use crate::errors::command_syntax_error::{CommandSyntaxError, CommandSyntaxErrorContext};
use crate::errors::error_types::{CommandErrorType, LITERAL_INCORRECT};
use crate::snbt::SnbtParser;
use crate::string_reader::StringReader;
use crate::suggestion::suggestions::{Suggestions, SuggestionsBuilder};

pub const ERROR_UNKNOWN_ITEM: CommandErrorType<1> = CommandErrorType::new(
    translation::java::ARGUMENT_ITEM_ID_INVALID,
    translation::java::ARGUMENT_ITEM_ID_INVALID,
);
pub const ERROR_UNKNOWN_TAG: CommandErrorType<1> = CommandErrorType::new(
    translation::java::ARGUMENTS_ITEM_TAG_UNKNOWN,
    translation::java::ARGUMENTS_ITEM_TAG_UNKNOWN,
);
pub const ERROR_UNKNOWN_COMPONENT: CommandErrorType<1> = CommandErrorType::new(
    translation::java::ARGUMENTS_ITEM_COMPONENT_UNKNOWN,
    translation::java::ARGUMENTS_ITEM_COMPONENT_UNKNOWN,
);
pub const ERROR_MALFORMED_COMPONENT: CommandErrorType<2> = CommandErrorType::new(
    translation::java::ARGUMENTS_ITEM_COMPONENT_MALFORMED,
    translation::java::ARGUMENTS_ITEM_COMPONENT_MALFORMED,
);
pub const ERROR_UNKNOWN_PREDICATE: CommandErrorType<1> = CommandErrorType::new(
    translation::java::ARGUMENTS_ITEM_PREDICATE_UNKNOWN,
    translation::java::ARGUMENTS_ITEM_PREDICATE_UNKNOWN,
);
pub const ERROR_MALFORMED_PREDICATE: CommandErrorType<2> = CommandErrorType::new(
    translation::java::ARGUMENTS_ITEM_PREDICATE_MALFORMED,
    translation::java::ARGUMENTS_ITEM_PREDICATE_MALFORMED,
);
const ERROR_INVALID_ID: CommandErrorType<0> = CommandErrorType::new(
    translation::java::ARGUMENT_ID_INVALID,
    translation::java::ARGUMENT_ID_INVALID,
);

const COUNT_ID: &str = "minecraft:count";

/// Vanilla `ItemPredicateArgument.Result`: every parsed test must pass.
#[derive(Clone)]
pub struct ItemPredicate(Vec<Test>);

impl ItemPredicate {
    pub const ANY: Self = Self(Vec::new());

    #[must_use]
    pub fn test(&self, stack: &ItemStack) -> bool {
        self.0.iter().all(|test| test.matches(stack))
    }
}

#[derive(Clone)]
enum Test {
    Item(u16),
    Tag(&'static [u16]),
    Not(Box<Self>),
    AnyOf(Vec<Self>),
    Always,
    Count(IntBounds),
    Has(DataComponent),
    Equals(DataComponent, Box<dyn DataComponentImpl>),
    Sub(Box<SubPredicate>),
}

impl Test {
    fn matches(&self, stack: &ItemStack) -> bool {
        match self {
            Self::Item(id) => stack.item.id == *id,
            Self::Tag(ids) => ids.contains(&stack.item.id),
            Self::Not(test) => !test.matches(stack),
            Self::AnyOf(tests) => tests.iter().any(|test| test.matches(stack)),
            Self::Always => true,
            Self::Count(bounds) => bounds.matches(i32::from(stack.item_count)),
            Self::Has(component) => stack.has_data_component(*component),
            Self::Equals(component, expected) => stack
                .get_data_component_by_id(*component)
                .is_some_and(|actual| actual.equal(expected.as_ref())),
            Self::Sub(predicate) => predicate.matches(stack),
        }
    }
}

pub struct ItemPredicateArgumentType;

impl<S: crate::source::CommandSource> ArgumentType<S> for ItemPredicateArgumentType {
    type Item = ItemPredicate;

    fn parse(&self, reader: &mut StringReader) -> Result<Self::Item, CommandSyntaxError> {
        let mut parser = Parser {
            reader,
            error: None,
        };
        match parser.top() {
            Some(tests) => Ok(ItemPredicate(tests)),
            None => Err(parser
                .error
                .map_or_else(|| ERROR_INVALID_ID.create(&*parser.reader), |(_, e)| e)),
        }
    }

    fn client_side_parser(&self) -> JavaClientArgumentType {
        JavaClientArgumentType::ItemPredicate
    }

    fn examples(&self) -> Vec<String> {
        vec![
            "stick".to_string(),
            "minecraft:stick".to_string(),
            "#stick".to_string(),
            "#stick{foo:'bar'}".to_string(),
        ]
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<S>,
        builder: SuggestionsBuilder,
    ) -> Suggestions {
        builder.build()
    }
}

impl ItemPredicateArgumentType {
    pub fn get<S: crate::source::CommandSource>(
        context: &CommandContext<S>,
        name: &str,
    ) -> Result<ItemPredicate, CommandSyntaxError> {
        Ok(context.get_argument::<ItemPredicate>(name)?.clone())
    }
}

/// Vanilla `ComponentPredicateParser` grammar, reporting the first error at the furthest
/// cursor like the packrat `ErrorCollector.LongestOnly`.
struct Parser<'r, 's> {
    reader: &'r mut StringReader<'s>,
    error: Option<(usize, CommandSyntaxError)>,
}

impl Parser<'_, '_> {
    fn store(&mut self, cursor: usize, error: CommandSyntaxError) {
        if self.error.as_ref().is_none_or(|(at, _)| cursor > *at) {
            self.error = Some((cursor, error));
        }
    }

    fn context(&self, cursor: usize) -> CommandSyntaxErrorContext {
        CommandSyntaxErrorContext {
            input: self.reader.string().to_string(),
            cursor,
        }
    }

    fn character(&mut self, expected: char) -> bool {
        self.reader.skip_whitespace();
        let cursor = self.reader.cursor();
        if self.reader.read() == Some(expected) {
            return true;
        }
        let error = LITERAL_INCORRECT.create(
            &self.context(cursor),
            TextComponent::text(expected.to_string()),
        );
        self.store(cursor, error);
        false
    }

    /// Vanilla `ResourceLookupRule`.
    fn lookup<T>(
        &mut self,
        validate: impl FnOnce(&StringReader, &Identifier) -> Result<T, CommandSyntaxError>,
    ) -> Option<T> {
        self.reader.skip_whitespace();
        let mark = self.reader.cursor();
        while self.reader.peek().is_some_and(Identifier::is_valid_char) {
            self.reader.skip();
        }
        let raw = &self.reader.string()[mark..self.reader.cursor()];
        let id = (!raw.is_empty())
            .then(|| Identifier::parse(raw).ok())
            .flatten();
        let result = match id {
            Some(id) => validate(self.reader, &id),
            None => Err(ERROR_INVALID_ID.create(&self.context(mark))),
        };
        result.map_err(|error| self.store(mark, error)).ok()
    }

    fn top(&mut self) -> Option<Vec<Test>> {
        let kind = self.kind()?;
        let after_kind = self.reader.cursor();
        if self.character('[') {
            let mut tests = kind;
            let mark = self.reader.cursor();
            match self.conditions() {
                Some(conditions) => tests.extend(conditions),
                None => self.reader.set_cursor(mark),
            }
            return self.character(']').then_some(tests);
        }
        self.reader.set_cursor(after_kind);
        Some(kind)
    }

    fn kind(&mut self) -> Option<Vec<Test>> {
        let mark = self.reader.cursor();
        if let Some(item) = self.lookup(element_type) {
            return Some(vec![item]);
        }
        self.reader.set_cursor(mark);
        if self.character('#') {
            return self.lookup(tag_type).map(|tag| vec![tag]);
        }
        self.reader.set_cursor(mark);
        if self.character('*') {
            return Some(Vec::new());
        }
        None
    }

    fn conditions(&mut self) -> Option<Vec<Test>> {
        let mut tests = vec![Test::AnyOf(self.alternatives()?)];
        let mark = self.reader.cursor();
        if self.character(',')
            && let Some(rest) = self.conditions()
        {
            tests.extend(rest);
        } else {
            self.reader.set_cursor(mark);
        }
        Some(tests)
    }

    fn alternatives(&mut self) -> Option<Vec<Test>> {
        let mut tests = vec![self.term()?];
        let mark = self.reader.cursor();
        if self.character('|')
            && let Some(rest) = self.alternatives()
        {
            tests.extend(rest);
        } else {
            self.reader.set_cursor(mark);
        }
        Some(tests)
    }

    fn term(&mut self) -> Option<Test> {
        let mark = self.reader.cursor();
        if let Some(test) = self.test() {
            return Some(test);
        }
        self.reader.set_cursor(mark);
        if self.character('!')
            && let Some(test) = self.test()
        {
            return Some(Test::Not(Box::new(test)));
        }
        self.reader.set_cursor(mark);
        None
    }

    fn test(&mut self) -> Option<Test> {
        let mark = self.reader.cursor();
        if let Some(component) = self.lookup(component_type)
            && self.character('=')
        {
            let value = self.tag()?;
            return self.finish(component.value_test(&value));
        }
        self.reader.set_cursor(mark);
        if let Some(predicate) = self.lookup(predicate_type)
            && self.character('~')
        {
            let value = self.tag()?;
            return self.finish(predicate.value_test(&value));
        }
        self.reader.set_cursor(mark);
        self.lookup(component_type)
            .map(|component| component.presence())
    }

    fn finish(
        &mut self,
        result: Result<Test, (&'static CommandErrorType<2>, String, String)>,
    ) -> Option<Test> {
        match result {
            Ok(test) => Some(test),
            Err((error, id, message)) => {
                let error = error.create(
                    &*self.reader,
                    TextComponent::text(id),
                    TextComponent::text(message),
                );
                self.store(self.reader.cursor(), error);
                None
            }
        }
    }

    fn tag(&mut self) -> Option<NbtTag> {
        self.reader.skip_whitespace();
        let mark = self.reader.cursor();
        SnbtParser::parse_for_commands(self.reader)
            .map_err(|error| self.store(mark, error))
            .ok()
    }
}

fn element_type(reader: &StringReader, id: &Identifier) -> Result<Test, CommandSyntaxError> {
    id.is_vanilla_then()
        .and_then(Item::from_registry_key)
        .map(|item| Test::Item(item.id))
        .ok_or_else(|| ERROR_UNKNOWN_ITEM.create(reader, TextComponent::text(id.to_string())))
}

fn tag_type(reader: &StringReader, id: &Identifier) -> Result<Test, CommandSyntaxError> {
    get_tag_ids(RegistryKey::Item, &id.to_string())
        .map(Test::Tag)
        .ok_or_else(|| ERROR_UNKNOWN_TAG.create(reader, TextComponent::text(id.to_string())))
}

/// Components without a persistent codec, which vanilla rejects as unknown.
const fn is_transient(component: DataComponent) -> bool {
    matches!(
        component,
        DataComponent::CreativeSlotLock
            | DataComponent::AdditionalTradeCost
            | DataComponent::MapPostProcessing
    )
}

enum ComponentType {
    Count,
    Real(DataComponent, String),
}

impl ComponentType {
    const fn presence(&self) -> Test {
        match self {
            Self::Count => Test::Always,
            Self::Real(component, _) => Test::Has(*component),
        }
    }

    fn value_test(
        &self,
        value: &NbtTag,
    ) -> Result<Test, (&'static CommandErrorType<2>, String, String)> {
        let malformed = |id: &str, message| (&ERROR_MALFORMED_COMPONENT, id.to_string(), message);
        match self {
            Self::Count => ints(value)
                .into_result()
                .map(Test::Count)
                .map_err(|message| malformed(COUNT_ID, message)),
            Self::Real(component, id) => decode_component(*component, value)
                .into_result()
                .map(|expected| Test::Equals(*component, expected))
                .map_err(|message| malformed(id, message)),
        }
    }
}

fn component_type(
    reader: &StringReader,
    id: &Identifier,
) -> Result<ComponentType, CommandSyntaxError> {
    let name = id.to_string();
    if name == COUNT_ID {
        return Ok(ComponentType::Count);
    }
    match DataComponent::try_from_name(&name) {
        Some(component) if !is_transient(component) => Ok(ComponentType::Real(component, name)),
        _ => Err(ERROR_UNKNOWN_COMPONENT.create(reader, TextComponent::text(name))),
    }
}

#[derive(Clone, Copy)]
enum SubKind {
    Damage,
    Enchantments,
    StoredEnchantments,
    Potions,
    CustomData,
    Container,
    Bundle,
    FireworkExplosion,
    Fireworks,
    WritableBook,
    WrittenBook,
    AttributeModifiers,
    Trim,
    JukeboxPlayable,
    VillagerVariant,
}

/// Vanilla `DataComponentPredicates`.
const PREDICATE_TYPES: [(&str, SubKind); 15] = [
    ("minecraft:damage", SubKind::Damage),
    ("minecraft:enchantments", SubKind::Enchantments),
    ("minecraft:stored_enchantments", SubKind::StoredEnchantments),
    ("minecraft:potion_contents", SubKind::Potions),
    ("minecraft:custom_data", SubKind::CustomData),
    ("minecraft:container", SubKind::Container),
    ("minecraft:bundle_contents", SubKind::Bundle),
    ("minecraft:firework_explosion", SubKind::FireworkExplosion),
    ("minecraft:fireworks", SubKind::Fireworks),
    ("minecraft:writable_book_content", SubKind::WritableBook),
    ("minecraft:written_book_content", SubKind::WrittenBook),
    ("minecraft:attribute_modifiers", SubKind::AttributeModifiers),
    ("minecraft:trim", SubKind::Trim),
    ("minecraft:jukebox_playable", SubKind::JukeboxPlayable),
    ("minecraft:villager/variant", SubKind::VillagerVariant),
];

enum PredicateType {
    Count,
    Sub(SubKind, String),
    Exists(DataComponent, String),
}

impl PredicateType {
    fn value_test(
        &self,
        value: &NbtTag,
    ) -> Result<Test, (&'static CommandErrorType<2>, String, String)> {
        let malformed = |id: &str, message| (&ERROR_MALFORMED_PREDICATE, id.to_string(), message);
        match self {
            Self::Count => ints(value)
                .into_result()
                .map(Test::Count)
                .map_err(|message| malformed(COUNT_ID, message)),
            Self::Sub(kind, id) => decode_sub(*kind, value)
                .into_result()
                .map(|predicate| Test::Sub(Box::new(predicate)))
                .map_err(|message| malformed(id, message)),
            Self::Exists(component, id) => as_map(value)
                .into_result()
                .map(|_| Test::Has(*component))
                .map_err(|message| malformed(id, message)),
        }
    }
}

fn predicate_type(
    reader: &StringReader,
    id: &Identifier,
) -> Result<PredicateType, CommandSyntaxError> {
    let name = id.to_string();
    if name == COUNT_ID {
        return Ok(PredicateType::Count);
    }
    if let Some((_, kind)) = PREDICATE_TYPES.iter().find(|(key, _)| *key == name) {
        return Ok(PredicateType::Sub(*kind, name));
    }
    DataComponent::try_from_name(&name)
        .map(|component| PredicateType::Exists(component, name.clone()))
        .ok_or_else(|| ERROR_UNKNOWN_PREDICATE.create(reader, TextComponent::text(name)))
}

/// Collects `RecordCodecBuilder` field results, which report errors last field first.
#[derive(Default)]
struct Record {
    errors: Vec<String>,
}

impl Record {
    fn field<T>(&mut self, decoded: Decoded<T>) -> Option<T> {
        let (value, error) = decoded.split();
        self.errors.extend(error);
        value
    }

    fn finish<T>(mut self, value: impl FnOnce() -> Option<T>) -> Decoded<T> {
        let value = value();
        if self.errors.is_empty() {
            return value.map_or_else(|| Decoded::error(""), Decoded::Ok);
        }
        self.errors.reverse();
        Decoded::Err(self.errors.join("; "), value)
    }
}

/// DFU `optionalFieldOf(name)` without a default.
fn opt<T>(
    map: &NbtCompound,
    name: &str,
    decode: impl FnOnce(&NbtTag) -> Decoded<T>,
) -> Decoded<Option<T>> {
    optional(map, name, |tag| decode(tag).map(Some), None)
}

fn boolean(tag: &NbtTag) -> Decoded<bool> {
    int(tag).map(|value| value as i8 != 0)
}

fn string(tag: &NbtTag) -> Decoded<String> {
    match tag {
        NbtTag::String(value) => Decoded::Ok(value.to_string()),
        _ => Decoded::error("Not a string"),
    }
}

/// DFU `Codec.stringResolver`, used by `StringRepresentable.fromEnum`.
fn named<T>(tag: &NbtTag, lookup: impl FnOnce(&str) -> Option<T>) -> Decoded<T> {
    string(tag).flat_map(|name| {
        lookup(&name).map_or_else(
            || Decoded::error(format!("Unknown element name:{name}")),
            Decoded::Ok,
        )
    })
}

fn bounds<T: Copy + PartialOrd + std::fmt::Display>(
    tag: &NbtTag,
    number: fn(&NbtTag) -> Decoded<T>,
) -> Decoded<(Option<T>, Option<T>)> {
    let range = || {
        as_map(tag).flat_map(|map| {
            let mut record = Record::default();
            let min = record.field(opt(map, "min", number));
            let max = record.field(opt(map, "max", number));
            record.finish(|| Some((min?, max?)))
        })
    };
    either(range(), || {
        number(tag).map(|value| (Some(value), Some(value)))
    })
    .flat_map(|(min, max)| match (min, max) {
        (Some(min), Some(max)) if min > max => Decoded::error(format!(
            "Swapped bounds in range: Optional[{min}] is higher than Optional[{max}]"
        )),
        _ => Decoded::Ok((min, max)),
    })
}

/// Vanilla `MinMaxBounds.Ints.CODEC`.
fn ints(tag: &NbtTag) -> Decoded<IntBounds> {
    bounds(tag, int).map(|(min, max)| IntBounds::from_bounds(Bounds::<i32>::new(min, max)))
}

/// Vanilla `MinMaxBounds.Doubles.CODEC`.
fn doubles(tag: &NbtTag) -> Decoded<DoubleBounds> {
    bounds(tag, |tag| double(tag).map(JavaDouble)).map(|(min, max)| {
        DoubleBounds::from_bounds(Bounds::<f64>::new(min.map(|v| v.0), max.map(|v| v.0)))
    })
}

/// A double that prints like Java's `Double.toString` for whole values.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
struct JavaDouble(f64);

impl std::fmt::Display for JavaDouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.0)
    }
}

fn int_in_range(
    tag: &NbtTag,
    min: i32,
    message: impl FnOnce(i32) -> String,
    max: i32,
) -> Decoded<NbtTag> {
    int(tag).flat_map(|value| {
        if (min..=max).contains(&value) {
            Decoded::Ok(NbtTag::Int(value))
        } else {
            Decoded::error(message(value))
        }
    })
}

/// Vanilla `CompoundTag.CODEC`.
fn compound_tag(tag: &NbtTag) -> Decoded<NbtCompound> {
    match tag {
        NbtTag::Compound(compound) => Decoded::Ok(compound.clone()),
        other => Decoded::error(format!("Not a compound tag: {}", java_string(other))),
    }
}

/// Vanilla `TagParser.FLATTENED_CODEC`.
fn flattened_compound(tag: &NbtTag) -> Decoded<NbtCompound> {
    string(tag).flat_map(|text| {
        let mut reader = StringReader::new(text.as_str());
        let parsed = SnbtParser::parse_for_commands(&mut reader);
        reader.skip_whitespace();
        match parsed {
            Ok(NbtTag::Compound(compound)) if !reader.can_read_char() => Decoded::Ok(compound),
            Ok(other) if !reader.can_read_char() => Decoded::error(format!(
                "Expected compound tag, got {}",
                java_string(&other)
            )),
            _ => Decoded::error(format!("Invalid SNBT: {text}")),
        }
    })
}

/// Decodes a component value with vanilla's persistent codec where Pumpkin's reader is more
/// lenient, so malformed values fail the same way.
fn decode_component(component: DataComponent, tag: &NbtTag) -> Decoded<Box<dyn DataComponentImpl>> {
    let checked = match component {
        DataComponent::MaxStackSize => int_in_range(
            tag,
            1,
            |n| format!("Value must be within range [1;99]: {n}"),
            99,
        ),
        DataComponent::MaxDamage => {
            int_in_range(tag, 1, |n| format!("Value must be positive: {n}"), i32::MAX)
        }
        DataComponent::Damage | DataComponent::RepairCost => int_in_range(
            tag,
            0,
            |n| format!("Value must be non-negative: {n}"),
            i32::MAX,
        ),
        DataComponent::CustomData => {
            either(compound_tag(tag), || flattened_compound(tag)).map(NbtTag::Compound)
        }
        DataComponent::Unbreakable
        | DataComponent::Glider
        | DataComponent::IntangibleProjectile => as_map(tag).map(|_| tag.clone()),
        _ => Decoded::Ok(tag.clone()),
    };
    checked.flat_map(|tag| {
        read_data(component, &tag).map_or_else(
            || Decoded::error(format!("Failed to decode: {}", java_string(&tag))),
            Decoded::Ok,
        )
    })
}

struct Registry {
    name: &'static str,
    tags: Option<RegistryKey>,
    contains: fn(&str) -> bool,
}

const ITEMS: Registry = Registry {
    name: "item",
    tags: Some(RegistryKey::Item),
    contains: |name| Item::from_registry_key(name).is_some(),
};
const ENCHANTMENTS: Registry = Registry {
    name: "enchantment",
    tags: Some(RegistryKey::Enchantment),
    contains: |name| Enchantment::from_name(name).is_some(),
};
const POTIONS: Registry = Registry {
    name: "potion",
    tags: Some(RegistryKey::Potion),
    contains: |name| Potion::from_name(name).is_some(),
};
const TRIM_MATERIALS: Registry = Registry {
    name: "trim_material",
    tags: None,
    contains: |name| TrimMaterial::from_name(name).is_some(),
};
const TRIM_PATTERNS: Registry = Registry {
    name: "trim_pattern",
    tags: None,
    contains: |name| TrimPattern::from_name(name).is_some(),
};
const JUKEBOX_SONGS: Registry = Registry {
    name: "jukebox_song",
    tags: None,
    contains: |name| JukeboxSong::from_name(name).is_some(),
};
const VILLAGER_TYPES: Registry = Registry {
    name: "villager_type",
    tags: None,
    contains: |name| VillagerType::from_name(name).is_some(),
};
const ATTRIBUTES: Registry = Registry {
    name: "attribute",
    tags: None,
    contains: |name| attribute_from_name(name).is_some(),
};

enum TagOrValues {
    Tag(Identifier),
    Values(Vec<String>),
}

/// Vanilla `HolderSetCodec` over `RegistryFixedCodec`, resolved to the members' ids without
/// the `minecraft` namespace.
fn holder_set(tag: &NbtTag, registry: &Registry) -> Decoded<Vec<String>> {
    let tag_key = || match tag {
        NbtTag::String(name) => name.strip_prefix('#').map_or_else(
            || Decoded::error("Not a tag id"),
            |id| identifier(&NbtTag::String(id.into())),
        ),
        _ => Decoded::error("Not a string"),
    };
    let element = |tag: &NbtTag| {
        identifier(tag).flat_map(|id| match id.is_vanilla_then() {
            Some(name) if (registry.contains)(name) => Decoded::Ok(name.to_string()),
            _ => Decoded::error(format!(
                "Failed to get element {id} from registry minecraft:{}",
                registry.name
            )),
        })
    };
    let values = || {
        either(list_of(tag, element), || {
            element(tag).map(|name| vec![name])
        })
    };
    either(tag_key().map(TagOrValues::Tag), || {
        values().map(TagOrValues::Values)
    })
    .flat_map(|resolved| match resolved {
        TagOrValues::Values(values) => Decoded::Ok(values),
        TagOrValues::Tag(id) => registry
            .tags
            .and_then(|key| get_tag_values(key, &id.to_string()))
            .map_or_else(
                || {
                    Decoded::error(format!(
                        "Missing tag: '{id}' in 'minecraft:{}'",
                        registry.name
                    ))
                },
                |names| Decoded::Ok(names.iter().map(ToString::to_string).collect()),
            ),
    })
}

fn bare(id: &str) -> &str {
    id.strip_prefix("minecraft:").unwrap_or(id)
}

/// Vanilla `CollectionPredicate`.
#[derive(Clone)]
struct Collection<P> {
    contains: Option<Vec<P>>,
    counts: Option<Vec<(P, IntBounds)>>,
    size: Option<IntBounds>,
}

impl<P> Collection<P> {
    fn test<T>(&self, values: &[T], matches: impl Fn(&P, &T) -> bool) -> bool {
        let count = |test: &P| values.iter().filter(|value| matches(test, value)).count();
        self.contains
            .as_ref()
            .is_none_or(|tests| tests.iter().all(|test| count(test) > 0))
            && self.counts.as_ref().is_none_or(|entries| {
                entries
                    .iter()
                    .all(|(test, bounds)| bounds.matches(count(test) as i32))
            })
            && self
                .size
                .is_none_or(|size| size.matches(values.len() as i32))
    }
}

fn collection<P>(tag: &NbtTag, element: &dyn Fn(&NbtTag) -> Decoded<P>) -> Decoded<Collection<P>> {
    let count_entry = |tag: &NbtTag| {
        as_map(tag).flat_map(|map| {
            let mut record = Record::default();
            let test = record.field(required(map, "test", element));
            let count = record.field(required(map, "count", ints));
            record.finish(|| Some((test?, count?)))
        })
    };
    as_map(tag).flat_map(|map| {
        let mut record = Record::default();
        let contains = record.field(opt(map, "contains", |tag| list_of(tag, element)));
        let counts = record.field(opt(map, "count", |tag| list_of(tag, count_entry)));
        let size = record.field(opt(map, "size", ints));
        record.finish(|| {
            Some(Collection {
                contains: contains?,
                counts: counts?,
                size: size?,
            })
        })
    })
}

/// DFU `Codec.unboundedMap` / `dispatchedMap` over a compound's entries.
fn compound_map<K, V>(
    tag: &NbtTag,
    entry: impl Fn(&str, &NbtTag) -> (Decoded<K>, Option<Decoded<V>>),
) -> Decoded<Vec<(K, V)>> {
    as_map(tag).flat_map(|map| {
        let mut entries = Vec::new();
        let mut errors = Vec::new();
        let mut missed = NbtCompound::new();
        for (raw_key, raw_value) in map.java_ordered_entries() {
            let (key, value) = entry(raw_key, raw_value);
            let (key, key_error) = key.split();
            let failed = key_error.is_some();
            errors.extend(key_error);
            let value_error = value.map(|value| {
                let (value, value_error) = value.split();
                if let (Some(key), Some(value)) = (key, value) {
                    entries.push((key, value));
                }
                value_error
            });
            if failed || matches!(value_error, Some(Some(_))) {
                missed.put(raw_key, raw_value.clone());
            }
            errors.extend(value_error.flatten());
        }
        if errors.is_empty() {
            Decoded::Ok(entries)
        } else {
            let message = format!(
                "{} missed input: {}",
                errors.join("; "),
                NbtTag::Compound(missed)
            );
            Decoded::Err(message, Some(entries))
        }
    })
}

#[derive(Clone)]
struct EnchantmentPredicate {
    enchantments: Option<Vec<String>>,
    levels: Option<IntBounds>,
}

impl EnchantmentPredicate {
    fn decode(tag: &NbtTag) -> Decoded<Self> {
        as_map(tag).flat_map(|map| {
            let mut record = Record::default();
            let enchantments = record.field(opt(map, "enchantments", |tag| {
                holder_set(tag, &ENCHANTMENTS)
            }));
            let levels = record.field(opt(map, "levels", ints));
            record.finish(|| {
                Some(Self {
                    enchantments: enchantments?,
                    levels: levels?,
                })
            })
        })
    }

    fn contained_in(&self, applied: &[(&'static Enchantment, i32)]) -> bool {
        match (&self.enchantments, self.levels) {
            (Some(enchantments), levels) => enchantments.iter().any(|name| {
                let level = applied
                    .iter()
                    .find(|(enchantment, _)| enchantment.registry_key == name)
                    .map_or(0, |(_, level)| *level);
                level != 0 && levels.is_none_or(|levels| levels.matches(level))
            }),
            (None, Some(levels)) => applied.iter().any(|(_, level)| levels.matches(*level)),
            (None, None) => !applied.is_empty(),
        }
    }
}

struct EffectView<'a> {
    id: &'a str,
    amplifier: i32,
    duration: i32,
    ambient: bool,
    visible: bool,
}

#[derive(Clone)]
struct MobEffectInstancePredicate {
    amplifier: Option<IntBounds>,
    duration: Option<IntBounds>,
    ambient: Option<bool>,
    visible: Option<bool>,
}

impl MobEffectInstancePredicate {
    fn decode(tag: &NbtTag) -> Decoded<Self> {
        as_map(tag).flat_map(|map| {
            let mut record = Record::default();
            let amplifier = record.field(opt(map, "amplifier", ints));
            let duration = record.field(opt(map, "duration", ints));
            let ambient = record.field(opt(map, "ambient", boolean));
            let visible = record.field(opt(map, "visible", boolean));
            record.finish(|| {
                Some(Self {
                    amplifier: amplifier?,
                    duration: duration?,
                    ambient: ambient?,
                    visible: visible?,
                })
            })
        })
    }

    fn matches(&self, effect: &EffectView) -> bool {
        self.amplifier.is_none_or(|b| b.matches(effect.amplifier))
            && self.duration.is_none_or(|b| b.matches(effect.duration))
            && self.ambient.is_none_or(|a| a == effect.ambient)
            && self.visible.is_none_or(|v| v == effect.visible)
    }
}

/// Vanilla `MobEffectsPredicate`, keyed by effect id without namespace.
type MobEffectsPredicate = Vec<(&'static str, MobEffectInstancePredicate)>;

fn mob_effects(tag: &NbtTag) -> Decoded<MobEffectsPredicate> {
    compound_map(tag, |key, value| {
        let effect = registry_entry(&NbtTag::String(key.into()), "mob_effect", |name| {
            StatusEffect::from_name(name).map(|effect| bare(effect.minecraft_name))
        });
        (effect, Some(MobEffectInstancePredicate::decode(value)))
    })
}

#[derive(Clone)]
struct FireworkPredicate {
    shape: Option<FireworkExplosionShape>,
    twinkle: Option<bool>,
    trail: Option<bool>,
}

impl FireworkPredicate {
    fn decode(tag: &NbtTag) -> Decoded<Self> {
        as_map(tag).flat_map(|map| {
            let mut record = Record::default();
            let shape = record.field(opt(map, "shape", |tag| {
                named(tag, FireworkExplosionShape::from_name)
            }));
            let twinkle = record.field(opt(map, "has_twinkle", boolean));
            let trail = record.field(opt(map, "has_trail", boolean));
            record.finish(|| {
                Some(Self {
                    shape: shape?,
                    twinkle: twinkle?,
                    trail: trail?,
                })
            })
        })
    }

    fn matches(&self, explosion: &FireworkExplosionImpl) -> bool {
        self.shape.is_none_or(|shape| shape == explosion.shape)
            && self
                .twinkle
                .is_none_or(|twinkle| twinkle == explosion.has_twinkle)
            && self.trail.is_none_or(|trail| trail == explosion.has_trail)
    }
}

#[derive(Clone)]
struct AttributeEntryPredicate {
    attribute: Option<Vec<String>>,
    id: Option<Identifier>,
    amount: Option<DoubleBounds>,
    operation: Option<Operation>,
    slot: Option<AttributeModifierSlot>,
}

impl AttributeEntryPredicate {
    fn decode(tag: &NbtTag) -> Decoded<Self> {
        as_map(tag).flat_map(|map| {
            let mut record = Record::default();
            let attribute = record.field(opt(map, "attribute", |tag| holder_set(tag, &ATTRIBUTES)));
            let id = record.field(opt(map, "id", identifier));
            let amount = record.field(opt(map, "amount", doubles));
            let operation = record.field(opt(map, "operation", |tag| {
                named(tag, Operation::from_name)
            }));
            let slot = record.field(opt(map, "slot", |tag| named(tag, slot_from_name)));
            record.finish(|| {
                Some(Self {
                    attribute: attribute?,
                    id: id?,
                    amount: amount?,
                    operation: operation?,
                    slot: slot?,
                })
            })
        })
    }

    fn matches(&self, modifier: &pumpkin_data::data_component_impl::Modifier) -> bool {
        self.attribute
            .as_ref()
            .is_none_or(|names| names.iter().any(|name| name == bare(modifier.r#type.name)))
            && self
                .id
                .as_ref()
                .is_none_or(|id| Identifier::parse(&modifier.id).is_ok_and(|actual| actual == *id))
            && self
                .amount
                .is_none_or(|amount| amount.matches(modifier.amount))
            && self
                .operation
                .is_none_or(|operation| operation == modifier.operation)
            && self.slot.as_ref().is_none_or(|slot| *slot == modifier.slot)
    }
}

/// Vanilla advancement `ItemPredicate`, used by the container and bundle predicates.
#[derive(Clone)]
struct ItemStackPredicate {
    items: Option<Vec<String>>,
    count: Option<IntBounds>,
    components: Vec<Test>,
}

impl ItemStackPredicate {
    fn decode(tag: &NbtTag) -> Decoded<Self> {
        as_map(tag).flat_map(|map| {
            let mut record = Record::default();
            let items = record.field(opt(map, "items", |tag| holder_set(tag, &ITEMS)));
            let count = record.field(opt(map, "count", ints));
            let exact = record.field(optional(map, "components", exact_components, Vec::new()));
            let partial = record.field(optional(map, "predicates", partial_predicates, Vec::new()));
            record.finish(|| {
                let mut components = exact?;
                components.extend(partial?);
                Some(Self {
                    items: items?,
                    count: count?,
                    components,
                })
            })
        })
    }

    fn matches(&self, stack: &ItemStack) -> bool {
        self.items
            .as_ref()
            .is_none_or(|items| items.iter().any(|name| name == stack.item.registry_key))
            && self
                .count
                .is_none_or(|count| count.matches(i32::from(stack.item_count)))
            && self.components.iter().all(|test| test.matches(stack))
    }
}

/// Vanilla `DataComponentExactPredicate.CODEC`.
fn exact_components(tag: &NbtTag) -> Decoded<Vec<Test>> {
    compound_map(tag, |key, value| {
        let component = component_key(key).flat_map(|component| {
            if is_transient(component) {
                Decoded::error(format!(
                    "Encountered transient component {}",
                    component.to_name()
                ))
            } else {
                Decoded::Ok(component)
            }
        });
        let decoded = match &component {
            Decoded::Ok(component) => {
                Some(decode_component(*component, value).map(|expected| (*component, expected)))
            }
            Decoded::Err(..) => None,
        };
        (component, decoded)
    })
    .map(|entries| {
        entries
            .into_iter()
            .map(|(_, (component, expected))| Test::Equals(component, expected))
            .collect()
    })
}

fn component_key(key: &str) -> Decoded<DataComponent> {
    registry_entry(&NbtTag::String(key.into()), "data_component_type", |name| {
        DataComponent::try_from_name(name)
    })
}

/// Vanilla `DataComponentPredicate.CODEC`.
fn partial_predicates(tag: &NbtTag) -> Decoded<Vec<Test>> {
    compound_map(tag, |key, value| {
        let key_tag = NbtTag::String(key.into());
        let kind = either(
            registry_entry(&key_tag, "data_component_predicate_type", |name| {
                PREDICATE_TYPES
                    .iter()
                    .find(|(id, _)| bare(id) == name)
                    .map(|(_, kind)| Ok(*kind))
            }),
            || component_key(key).map(Err),
        );
        let decoded = match &kind {
            Decoded::Ok(Ok(kind)) => Some(decode_sub(*kind, value).map(|p| Test::Sub(Box::new(p)))),
            Decoded::Ok(Err(component)) => Some(as_map(value).map(|_| Test::Has(*component))),
            Decoded::Err(..) => None,
        };
        (kind, decoded)
    })
    .map(|entries| entries.into_iter().map(|(_, test)| test).collect())
}

#[derive(Clone)]
enum SubPredicate {
    Damage {
        durability: Option<IntBounds>,
        damage: Option<IntBounds>,
    },
    Enchantments(Vec<EnchantmentPredicate>),
    StoredEnchantments(Vec<EnchantmentPredicate>),
    Potions {
        potions: Option<Vec<String>>,
        effects: Option<Collection<MobEffectsPredicate>>,
    },
    CustomData(NbtCompound),
    Container(Option<Collection<ItemStackPredicate>>),
    Bundle(Option<Collection<ItemStackPredicate>>),
    FireworkExplosion(FireworkPredicate),
    Fireworks {
        explosions: Option<Collection<FireworkPredicate>>,
        flight_duration: Option<IntBounds>,
    },
    WritableBook(Option<Collection<String>>),
    WrittenBook {
        pages: Option<Collection<TextComponent>>,
        author: Option<String>,
        title: Option<String>,
        generation: Option<IntBounds>,
        resolved: Option<bool>,
    },
    AttributeModifiers(Option<Collection<AttributeEntryPredicate>>),
    Trim {
        material: Option<Vec<String>>,
        pattern: Option<Vec<String>>,
    },
    JukeboxPlayable(Option<Vec<String>>),
    VillagerVariant(Vec<String>),
}

#[expect(clippy::too_many_lines, reason = "one arm per vanilla predicate type")]
fn decode_sub(kind: SubKind, tag: &NbtTag) -> Decoded<SubPredicate> {
    let items = |tag: &NbtTag| {
        as_map(tag).flat_map(|map| {
            let mut record = Record::default();
            let items = record.field(opt(map, "items", |tag| {
                collection(tag, &ItemStackPredicate::decode)
            }));
            record.finish(|| items)
        })
    };
    match kind {
        SubKind::Damage => as_map(tag).flat_map(|map| {
            let mut record = Record::default();
            let durability = record.field(opt(map, "durability", ints));
            let damage = record.field(opt(map, "damage", ints));
            record.finish(|| {
                Some(SubPredicate::Damage {
                    durability: durability?,
                    damage: damage?,
                })
            })
        }),
        SubKind::Enchantments => {
            list_of(tag, EnchantmentPredicate::decode).map(SubPredicate::Enchantments)
        }
        SubKind::StoredEnchantments => {
            list_of(tag, EnchantmentPredicate::decode).map(SubPredicate::StoredEnchantments)
        }
        SubKind::Potions => as_map(tag).flat_map(|map| {
            let mut record = Record::default();
            let potions = record.field(opt(map, "potions", |tag| holder_set(tag, &POTIONS)));
            let effects = record.field(opt(map, "effects", |tag| collection(tag, &mob_effects)));
            record.finish(|| {
                Some(SubPredicate::Potions {
                    potions: potions?,
                    effects: effects?,
                })
            })
        }),
        SubKind::CustomData => {
            either(flattened_compound(tag), || compound_tag(tag)).map(SubPredicate::CustomData)
        }
        SubKind::Container => items(tag).map(SubPredicate::Container),
        SubKind::Bundle => items(tag).map(SubPredicate::Bundle),
        SubKind::FireworkExplosion => {
            FireworkPredicate::decode(tag).map(SubPredicate::FireworkExplosion)
        }
        SubKind::Fireworks => as_map(tag).flat_map(|map| {
            let mut record = Record::default();
            let explosions = record.field(opt(map, "explosions", |tag| {
                collection(tag, &FireworkPredicate::decode)
            }));
            let flight_duration = record.field(opt(map, "flight_duration", ints));
            record.finish(|| {
                Some(SubPredicate::Fireworks {
                    explosions: explosions?,
                    flight_duration: flight_duration?,
                })
            })
        }),
        SubKind::WritableBook => as_map(tag).flat_map(|map| {
            let mut record = Record::default();
            let pages = record.field(opt(map, "pages", |tag| collection(tag, &string)));
            record.finish(|| pages.map(SubPredicate::WritableBook))
        }),
        SubKind::WrittenBook => as_map(tag).flat_map(|map| {
            let mut record = Record::default();
            let pages = record.field(opt(map, "pages", |tag| {
                collection(tag, &|page| Decoded::Ok(TextComponent::from_nbt(page)))
            }));
            let author = record.field(opt(map, "author", string));
            let title = record.field(opt(map, "title", string));
            let generation = record.field(opt(map, "generation", ints));
            let resolved = record.field(opt(map, "resolved", boolean));
            record.finish(|| {
                Some(SubPredicate::WrittenBook {
                    pages: pages?,
                    author: author?,
                    title: title?,
                    generation: generation?,
                    resolved: resolved?,
                })
            })
        }),
        SubKind::AttributeModifiers => as_map(tag).flat_map(|map| {
            let mut record = Record::default();
            let modifiers = record.field(opt(map, "modifiers", |tag| {
                collection(tag, &AttributeEntryPredicate::decode)
            }));
            record.finish(|| modifiers.map(SubPredicate::AttributeModifiers))
        }),
        SubKind::Trim => as_map(tag).flat_map(|map| {
            let mut record = Record::default();
            let material =
                record.field(opt(map, "material", |tag| holder_set(tag, &TRIM_MATERIALS)));
            let pattern = record.field(opt(map, "pattern", |tag| holder_set(tag, &TRIM_PATTERNS)));
            record.finish(|| {
                Some(SubPredicate::Trim {
                    material: material?,
                    pattern: pattern?,
                })
            })
        }),
        SubKind::JukeboxPlayable => as_map(tag).flat_map(|map| {
            let mut record = Record::default();
            let song = record.field(opt(map, "song", |tag| holder_set(tag, &JUKEBOX_SONGS)));
            record.finish(|| song.map(SubPredicate::JukeboxPlayable))
        }),
        SubKind::VillagerVariant => {
            holder_set(tag, &VILLAGER_TYPES).map(SubPredicate::VillagerVariant)
        }
    }
}

fn contains_name(names: &[String], id: &str) -> bool {
    names.iter().any(|name| name == bare(id))
}

impl SubPredicate {
    #[expect(clippy::too_many_lines, reason = "one arm per vanilla predicate type")]
    fn matches(&self, stack: &ItemStack) -> bool {
        match self {
            Self::Damage { durability, damage } => {
                let Some(DamageImpl { damage: current }) = stack.get_data_component::<DamageImpl>()
                else {
                    return false;
                };
                let max_damage = stack
                    .get_data_component::<MaxDamageImpl>()
                    .map_or(0, |max| max.max_damage);
                durability.is_none_or(|b| b.matches(max_damage - current))
                    && damage.is_none_or(|b| b.matches(*current))
            }
            Self::Enchantments(predicates) => stack
                .get_data_component::<EnchantmentsImpl>()
                .is_some_and(|applied| {
                    predicates
                        .iter()
                        .all(|p| p.contained_in(&applied.enchantment))
                }),
            Self::StoredEnchantments(predicates) => stack
                .get_data_component::<StoredEnchantmentsImpl>()
                .is_some_and(|applied| {
                    predicates
                        .iter()
                        .all(|p| p.contained_in(&applied.enchantment))
                }),
            Self::Potions { potions, effects } => {
                let Some(contents) = stack.get_data_component::<PotionContentsImpl>() else {
                    return false;
                };
                let potion = contents
                    .potion_id
                    .and_then(|id| u8::try_from(id).ok())
                    .and_then(Potion::from_id);
                if let Some(potions) = potions
                    && !potion.is_some_and(|potion| contains_name(potions, potion.name))
                {
                    return false;
                }
                let all_effects: Vec<EffectView> = potion
                    .iter()
                    .flat_map(|potion| potion.effects.iter())
                    .map(|effect| EffectView {
                        id: bare(effect.effect_type.minecraft_name),
                        amplifier: i32::from(effect.amplifier),
                        duration: effect.duration,
                        ambient: effect.ambient,
                        visible: effect.show_particles,
                    })
                    .chain(contents.custom_effects.iter().map(|effect| EffectView {
                        id: bare(&effect.effect_id),
                        amplifier: effect.amplifier,
                        duration: effect.duration,
                        ambient: effect.ambient,
                        visible: effect.show_particles,
                    }))
                    .collect();
                effects.as_ref().is_none_or(|effects| {
                    effects.test(&all_effects, |predicate, effect| {
                        predicate
                            .iter()
                            .find(|(id, _)| *id == effect.id)
                            .is_some_and(|(_, instance)| instance.matches(effect))
                    })
                })
            }
            Self::CustomData(expected) => {
                let actual = stack
                    .get_data_component::<CustomDataImpl>()
                    .map_or_else(NbtCompound::new, |data| data.data.clone());
                compare_nbt(
                    &NbtTag::Compound(expected.clone()),
                    &NbtTag::Compound(actual),
                )
            }
            Self::Container(items) => {
                stack
                    .get_data_component::<ContainerImpl>()
                    .is_some_and(|container| {
                        let stacks: Vec<&ItemStack> = container
                            .items
                            .iter()
                            .map(|(_, stack)| stack)
                            .filter(|stack| !stack.is_empty())
                            .collect();
                        items
                            .as_ref()
                            .is_none_or(|items| items.test(&stacks, |p, stack| p.matches(stack)))
                    })
            }
            Self::Bundle(items) => stack
                .get_data_component::<BundleContentsImpl>()
                .is_some_and(|bundle| {
                    items
                        .as_ref()
                        .is_none_or(|items| items.test(&bundle.items, ItemStackPredicate::matches))
                }),
            Self::FireworkExplosion(predicate) => stack
                .get_data_component::<FireworkExplosionImpl>()
                .is_some_and(|explosion| predicate.matches(explosion)),
            Self::Fireworks {
                explosions,
                flight_duration,
            } => stack
                .get_data_component::<FireworksImpl>()
                .is_some_and(|fireworks| {
                    explosions.as_ref().is_none_or(|explosions| {
                        explosions.test(&fireworks.explosions, FireworkPredicate::matches)
                    }) && flight_duration.is_none_or(|b| b.matches(fireworks.flight_duration))
                }),
            Self::WritableBook(pages) => stack
                .get_data_component::<WritableBookContentImpl>()
                .is_some_and(|book| {
                    pages.as_ref().is_none_or(|pages| {
                        pages.test(&book.pages, |expected, page| expected == page)
                    })
                }),
            Self::WrittenBook {
                pages,
                author,
                title,
                generation,
                resolved,
            } => stack
                .get_data_component::<WrittenBookContentImpl>()
                .is_some_and(|book| {
                    author.as_ref().is_none_or(|author| *author == book.author)
                        && title.as_ref().is_none_or(|title| *title == book.title)
                        && generation.is_none_or(|b| b.matches(book.generation))
                        && resolved.is_none_or(|resolved| resolved == book.resolved)
                        && pages.as_ref().is_none_or(|pages| {
                            pages.test(&book.pages, |expected, page| expected == page)
                        })
                }),
            Self::AttributeModifiers(modifiers) => stack
                .get_data_component::<AttributeModifiersImpl>()
                .is_some_and(|component| {
                    modifiers.as_ref().is_none_or(|modifiers| {
                        modifiers.test(
                            &component.attribute_modifiers,
                            AttributeEntryPredicate::matches,
                        )
                    })
                }),
            Self::Trim { material, pattern } => {
                stack.get_data_component::<TrimImpl>().is_some_and(|trim| {
                    let in_set = |names: &[String], holder: &NbtTag| match holder {
                        NbtTag::String(id) => contains_name(names, id),
                        _ => false,
                    };
                    material
                        .as_ref()
                        .is_none_or(|names| in_set(names, &trim.material))
                        && pattern
                            .as_ref()
                            .is_none_or(|names| in_set(names, &trim.pattern))
                })
            }
            Self::JukeboxPlayable(songs) => stack
                .get_data_component::<JukeboxPlayableImpl>()
                .is_some_and(|playable| {
                    songs
                        .as_ref()
                        .is_none_or(|songs| contains_name(songs, playable.song))
                }),
            Self::VillagerVariant(types) => stack
                .get_data_component::<VillagerVariantImpl>()
                .is_some_and(|variant| contains_name(types, &variant.value)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::DummySource;
    use std::borrow::Cow;

    fn parse(input: &str) -> Result<ItemPredicate, CommandSyntaxError> {
        ArgumentType::<DummySource>::parse(
            &ItemPredicateArgumentType,
            &mut StringReader::new(input),
        )
    }

    fn matches(input: &str, stack: &ItemStack) -> bool {
        parse(input).unwrap().test(stack)
    }

    #[test]
    fn component_equality_uses_prototype_defaults() {
        let diamond = ItemStack::new(5, &Item::DIAMOND);
        let sword = ItemStack::new(1, &Item::DIAMOND_SWORD);
        assert!(!matches("minecraft:diamond[minecraft:damage=0]", &diamond));
        assert!(matches("diamond_sword[damage=0]", &sword));
        assert!(matches("*[max_stack_size=64]", &diamond));
    }

    #[test]
    fn count_sub_predicate_and_alternatives() {
        let diamond = ItemStack::new(5, &Item::DIAMOND);
        assert!(matches("*[count~{min:4}]", &diamond));
        assert!(!matches("*[count~{max:4}]", &diamond));
        assert!(matches("*[count=5]", &diamond));
        assert!(matches("*[!damage, count~1|count~5]", &diamond));
        assert!(!matches("*[damage|count~1]", &diamond));
        assert!(matches("*[]", &diamond));
    }

    #[test]
    fn enchantments_predicate() {
        let mut sword = ItemStack::new(1, &Item::DIAMOND_SWORD);
        sword.set_data_component(EnchantmentsImpl {
            enchantment: Cow::Owned(vec![(&Enchantment::SHARPNESS, 3)]),
        });
        assert!(matches(
            "*[enchantments~[{enchantments:\"sharpness\",levels:{min:2}}]]",
            &sword
        ));
        assert!(!matches(
            "*[enchantments~[{enchantments:\"sharpness\",levels:4}]]",
            &sword
        ));
        assert!(matches("*[enchantments~[{}]]", &sword));
        assert!(!matches(
            "diamond_sword[enchantments~[{enchantments:\"#minecraft:curse\"}]]",
            &sword
        ));
    }

    #[test]
    fn errors_match_vanilla_keys() {
        assert!(parse("diamond[foo=1]").is_err_and(|e| e.is(&ERROR_UNKNOWN_COMPONENT)));
        assert!(parse("diamond[foo~1]").is_err_and(|e| e.is(&ERROR_UNKNOWN_COMPONENT)));
        assert!(parse("diamond[damage=-1]").is_err_and(|e| e.is(&ERROR_MALFORMED_COMPONENT)));
        assert!(
            parse("diamond[count~{min:5,max:1}]").is_err_and(|e| e.is(&ERROR_MALFORMED_PREDICATE))
        );
        assert!(parse("not_an_item").is_err_and(|e| e.is(&ERROR_UNKNOWN_ITEM)));
        assert!(parse("#not_a_tag").is_err_and(|e| e.is(&ERROR_UNKNOWN_TAG)));
        assert!(parse("diamond[damage").is_err_and(|e| e.is(&LITERAL_INCORRECT)));
        assert!(parse("diamond[creative_slot_lock]").is_err());
    }
}
