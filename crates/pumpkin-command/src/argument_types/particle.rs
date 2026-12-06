use std::borrow::Cow;
use std::fmt::Write as _;

use crate::argument_types::FromStringReader;
use crate::argument_types::argument_type::{ArgumentType, JavaClientArgumentType};
use crate::context::command_context::CommandContext;
use crate::errors::command_syntax_error::CommandSyntaxError;
use crate::errors::error_types::CommandErrorType;
use crate::snbt::SnbtParser;
use crate::string_reader::StringReader;
use crate::suggestion::suggestions::{Suggestions, SuggestionsBuilder};
use pumpkin_data::game_event::PositionSourceType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_data::particle::Particle;
use pumpkin_data::{Block, BlockStateId, Property, translation};
use pumpkin_nbt::compound::{NbtCompound, quote_and_escape};
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::ser::NetworkWriteExt;
use pumpkin_util::identifier::{Identifier, IdentifierError};
use pumpkin_util::math::java_number_to_string;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::text::TextComponent;

pub const ERROR_UNKNOWN_PARTICLE: CommandErrorType<1> = CommandErrorType::new(
    translation::java::PARTICLE_NOTFOUND,
    translation::bedrock::COMMANDS_PARTICLE_NOTFOUND,
);

pub const ERROR_INVALID_OPTIONS: CommandErrorType<1> = CommandErrorType::new(
    translation::java::PARTICLE_INVALIDOPTIONS,
    translation::java::PARTICLE_INVALIDOPTIONS,
);

/// A particle type with its options already encoded for `CLevelParticles`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParticleOptions {
    pub particle: Particle,
    pub data: Vec<u8>,
}

pub struct ParticleArgumentType;

impl<S: crate::source::CommandSource> ArgumentType<S> for ParticleArgumentType {
    type Item = ParticleOptions;

    fn parse(&self, reader: &mut StringReader) -> Result<Self::Item, CommandSyntaxError> {
        let identifier = Identifier::from_reader(reader)?;
        let particle = identifier
            .is_vanilla_then()
            .and_then(Particle::from_name)
            .ok_or_else(|| {
                ERROR_UNKNOWN_PARTICLE.create(reader, TextComponent::text(identifier.to_string()))
            })?;
        let options = if reader.peek() == Some('{') {
            SnbtParser::parse_for_commands(reader)?
        } else {
            NbtTag::Compound(NbtCompound::new())
        };
        let data = encode_options(particle, &options).map_err(|message| {
            ERROR_INVALID_OPTIONS.create_without_context(TextComponent::text(message))
        })?;
        Ok(ParticleOptions { particle, data })
    }

    fn client_side_parser(&self) -> JavaClientArgumentType {
        JavaClientArgumentType::Particle
    }

    fn examples(&self) -> Vec<String> {
        examples!("foo", "foo:bar", "particle{foo:bar}")
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<S>,
        builder: SuggestionsBuilder,
    ) -> Suggestions {
        let particles = (0..=124u16)
            .filter_map(Particle::from_id)
            .map(|p| format!("{p:?}").to_lowercase())
            .collect();
        builder.filter_and_suggest_lowercase(particles).build()
    }
}

impl ParticleArgumentType {
    pub fn get<'a, S: crate::source::CommandSource>(
        context: &'a CommandContext<S>,
        name: &str,
    ) -> Result<&'a ParticleOptions, CommandSyntaxError> {
        context.get_argument::<ParticleOptions>(name)
    }
}

/// A DFU `DataResult`: an error may still carry a partial value.
pub(crate) enum Decoded<T> {
    Ok(T),
    Err(String, Option<T>),
}

impl<T> Decoded<T> {
    pub(crate) fn error(message: impl Into<String>) -> Self {
        Self::Err(message.into(), None)
    }

    pub(crate) fn split(self) -> (Option<T>, Option<String>) {
        match self {
            Self::Ok(value) => (Some(value), None),
            Self::Err(message, partial) => (partial, Some(message)),
        }
    }

    pub(crate) fn map<U>(self, f: impl FnOnce(T) -> U) -> Decoded<U> {
        match self {
            Self::Ok(value) => Decoded::Ok(f(value)),
            Self::Err(message, partial) => Decoded::Err(message, partial.map(f)),
        }
    }

    pub(crate) fn flat_map<U>(self, f: impl FnOnce(T) -> Decoded<U>) -> Decoded<U> {
        match self {
            Self::Ok(value) => f(value),
            Self::Err(message, None) => Decoded::Err(message, None),
            Self::Err(message, Some(partial)) => match f(partial) {
                Decoded::Ok(value) => Decoded::Err(message, Some(value)),
                Decoded::Err(second, partial) => {
                    Decoded::Err(format!("{message}; {second}"), partial)
                }
            },
        }
    }

    pub(crate) fn into_result(self) -> Result<T, String> {
        match self {
            Self::Ok(value) => Ok(value),
            Self::Err(message, _) => Err(message),
        }
    }
}

/// DFU `EitherCodec.decode`.
pub(crate) fn either<T>(first: Decoded<T>, second: impl FnOnce() -> Decoded<T>) -> Decoded<T> {
    let Decoded::Err(first_message, first_partial) = first else {
        return first;
    };
    match second() {
        Decoded::Ok(value) => Decoded::Ok(value),
        Decoded::Err(_, _) if first_partial.is_some() => Decoded::Err(first_message, first_partial),
        Decoded::Err(message, Some(partial)) => Decoded::Err(message, Some(partial)),
        Decoded::Err(second_message, None) => Decoded::error(format!(
            "Failed to parse either. First: {first_message}; Second: {second_message}"
        )),
    }
}

/// `RecordCodecBuilder` reports field errors last field first.
fn join_errors(errors: impl IntoIterator<Item = Option<String>>) -> Option<String> {
    let errors: Vec<String> = errors.into_iter().flatten().collect();
    (!errors.is_empty()).then(|| errors.join("; "))
}

fn record2<A, B>(a: Decoded<A>, b: Decoded<B>) -> Decoded<(A, B)> {
    let ((a, a_error), (b, b_error)) = (a.split(), b.split());
    let value = a.zip(b);
    match (join_errors([b_error, a_error]), value) {
        (Some(message), value) => Decoded::Err(message, value),
        (None, Some(value)) => Decoded::Ok(value),
        (None, None) => Decoded::error(""),
    }
}

fn record3<A, B, C>(a: Decoded<A>, b: Decoded<B>, c: Decoded<C>) -> Decoded<(A, B, C)> {
    let ((a, a_error), (b, b_error), (c, c_error)) = (a.split(), b.split(), c.split());
    let value = a.zip(b).zip(c).map(|((a, b), c)| (a, b, c));
    match (join_errors([c_error, b_error, a_error]), value) {
        (Some(message), value) => Decoded::Err(message, value),
        (None, Some(value)) => Decoded::Ok(value),
        (None, None) => Decoded::error(""),
    }
}

pub(crate) fn required<T>(
    map: &NbtCompound,
    name: &str,
    decode: impl FnOnce(&NbtTag) -> Decoded<T>,
) -> Decoded<T> {
    map.get(name).map_or_else(
        || {
            Decoded::error(format!(
                "No key {name} in MapLike[{}]",
                java_string(&NbtTag::Compound(map.clone()))
            ))
        },
        decode,
    )
}

pub(crate) fn optional<T>(
    map: &NbtCompound,
    name: &str,
    decode: impl FnOnce(&NbtTag) -> Decoded<T>,
    default: T,
) -> Decoded<T> {
    let Some(tag) = map.get(name) else {
        return Decoded::Ok(default);
    };
    // DFU `OptionalFieldCodec` keeps the default as a partial result when the field fails.
    match decode(tag) {
        Decoded::Err(message, None) => Decoded::Err(message, Some(default)),
        decoded => decoded,
    }
}

pub(crate) fn as_map(tag: &NbtTag) -> Decoded<&NbtCompound> {
    match tag {
        NbtTag::Compound(map) => Decoded::Ok(map),
        other => Decoded::error(format!("Not a map: {}", java_string(other))),
    }
}

fn float(tag: &NbtTag) -> Decoded<f32> {
    match *tag {
        NbtTag::Byte(v) => Decoded::Ok(f32::from(v)),
        NbtTag::Short(v) => Decoded::Ok(f32::from(v)),
        NbtTag::Int(v) => Decoded::Ok(v as f32),
        NbtTag::Long(v) => Decoded::Ok(v as f32),
        NbtTag::Float(v) => Decoded::Ok(v),
        NbtTag::Double(v) => Decoded::Ok(v as f32),
        _ => Decoded::error("Not a number"),
    }
}

pub(crate) fn double(tag: &NbtTag) -> Decoded<f64> {
    match *tag {
        NbtTag::Byte(v) => Decoded::Ok(f64::from(v)),
        NbtTag::Short(v) => Decoded::Ok(f64::from(v)),
        NbtTag::Int(v) => Decoded::Ok(f64::from(v)),
        NbtTag::Long(v) => Decoded::Ok(v as f64),
        NbtTag::Float(v) => Decoded::Ok(f64::from(v)),
        NbtTag::Double(v) => Decoded::Ok(v),
        _ => Decoded::error("Not a number"),
    }
}

pub(crate) fn int(tag: &NbtTag) -> Decoded<i32> {
    match *tag {
        NbtTag::Byte(v) => Decoded::Ok(i32::from(v)),
        NbtTag::Short(v) => Decoded::Ok(i32::from(v)),
        NbtTag::Int(v) => Decoded::Ok(v),
        NbtTag::Long(v) => Decoded::Ok(v as i32),
        NbtTag::Float(v) => Decoded::Ok(v as i32),
        NbtTag::Double(v) => Decoded::Ok(v as i32),
        _ => Decoded::error("Not a number"),
    }
}

fn positive_int(tag: &NbtTag) -> Decoded<i32> {
    int(tag).flat_map(|n| {
        if n >= 1 {
            Decoded::Ok(n)
        } else {
            Decoded::error(format!("Value must be positive: {n}"))
        }
    })
}

/// Vanilla `ScalableParticleOptionsBase.SCALE`.
fn scale(tag: &NbtTag) -> Decoded<f32> {
    float(tag).flat_map(|v| {
        if (0.01..=4.0).contains(&v) {
            Decoded::Ok(v)
        } else {
            Decoded::error(format!(
                "Value must be within range [0.01;4.0]: {}",
                java_number_to_string(v)
            ))
        }
    })
}

/// Vanilla `NbtOps.getList`: every `CollectionTag` is a list.
fn collection(tag: &NbtTag) -> Option<Vec<NbtTag>> {
    match tag {
        NbtTag::List(list) => Some(list.clone()),
        NbtTag::ByteArray(bytes) => Some(bytes.iter().map(|&b| NbtTag::Byte(b)).collect()),
        NbtTag::IntArray(ints) => Some(ints.iter().map(|&i| NbtTag::Int(i)).collect()),
        NbtTag::LongArray(longs) => Some(longs.iter().map(|&l| NbtTag::Long(l)).collect()),
        _ => None,
    }
}

/// DFU `ListCodec.decode`.
pub(crate) fn list_of<T>(tag: &NbtTag, element: impl Fn(&NbtTag) -> Decoded<T>) -> Decoded<Vec<T>> {
    let Some(tags) = collection(tag) else {
        return Decoded::error(format!("Not a list: {}", java_string(tag)));
    };
    let mut values = Vec::with_capacity(tags.len());
    let mut message: Option<String> = None;
    for tag in &tags {
        let (value, error) = element(tag).split();
        values.extend(value);
        if let Some(error) = error {
            message = Some(match message {
                Some(previous) => format!("{error}; {previous}"),
                None => error,
            });
        }
    }
    match message {
        Some(message) => Decoded::Err(message, Some(values)),
        None => Decoded::Ok(values),
    }
}

/// Vanilla `Util.fixedSize(List, int)`.
fn fixed_size<T>(mut list: Vec<T>, size: usize) -> Decoded<Vec<T>> {
    if list.len() == size {
        return Decoded::Ok(list);
    }
    let message = format!("Input is not a list of {size} elements");
    if list.len() > size {
        list.truncate(size);
        Decoded::Err(message, Some(list))
    } else {
        Decoded::error(message)
    }
}

/// Vanilla `ARGB.as8BitChannel`.
fn as_8bit_channel(value: f32) -> i32 {
    (value * 255.0).floor() as i32
}

/// Vanilla `ARGB.colorFromFloat`.
fn color_from_float(alpha: f32, red: f32, green: f32, blue: f32) -> i32 {
    [alpha, red, green, blue]
        .into_iter()
        .fold(0, |color, channel| {
            color << 8 | (as_8bit_channel(channel) & 0xFF)
        })
}

/// Vanilla `ExtraCodecs.RGB_COLOR_CODEC`.
fn rgb_color(tag: &NbtTag) -> Decoded<i32> {
    either(int(tag), || {
        list_of(tag, float)
            .flat_map(|list| fixed_size(list, 3))
            .map(|v| color_from_float(1.0, v[0], v[1], v[2]))
    })
}

/// Vanilla `ExtraCodecs.ARGB_COLOR_CODEC`.
fn argb_color(tag: &NbtTag) -> Decoded<i32> {
    either(int(tag), || {
        list_of(tag, float)
            .flat_map(|list| fixed_size(list, 4))
            .map(|v| color_from_float(v[3], v[0], v[1], v[2]))
    })
}

/// Vanilla `Vec3.CODEC`.
fn vec3(tag: &NbtTag) -> Decoded<[f64; 3]> {
    list_of(tag, double)
        .flat_map(|list| fixed_size(list, 3))
        .map(|v| [v[0], v[1], v[2]])
}

/// Vanilla `BlockPos.CODEC` through `NbtOps.getIntStream`.
fn block_pos(tag: &NbtTag) -> Decoded<BlockPos> {
    let ints: Vec<i32> = if let NbtTag::IntArray(ints) = tag {
        ints.clone()
    } else {
        let Some(tags) = collection(tag) else {
            return Decoded::error("Not a list");
        };
        let mut ints = Vec::with_capacity(tags.len());
        for element in &tags {
            match int(element) {
                Decoded::Ok(value) => ints.push(value),
                Decoded::Err(_, _) => {
                    return Decoded::error(format!(
                        "Some elements are not ints: {}",
                        java_string(tag)
                    ));
                }
            }
        }
        ints
    };
    let message = "Input is not a list of 3 ints";
    match ints.len() {
        3 => Decoded::Ok(BlockPos::new(ints[0], ints[1], ints[2])),
        n if n > 3 => Decoded::Err(
            message.to_string(),
            Some(BlockPos::new(ints[0], ints[1], ints[2])),
        ),
        _ => Decoded::error(message),
    }
}

/// Vanilla `Identifier.read`.
pub(crate) fn identifier(tag: &NbtTag) -> Decoded<Identifier> {
    let NbtTag::String(input) = tag else {
        return Decoded::error("Not a string");
    };
    match Identifier::parse(input) {
        Ok(id) => Decoded::Ok(id),
        Err(IdentifierError::InvalidNamespace(id)) => Decoded::error(format!(
            "Not a valid resource location: {input} Non [a-z0-9_.-] character in namespace of identifier: {id}"
        )),
        Err(IdentifierError::InvalidPath(id)) => Decoded::error(format!(
            "Not a valid resource location: {input} Non [a-z0-9/._-] character in path of location: {id}"
        )),
    }
}

/// Vanilla `Registry.byNameCodec` for a built-in registry.
pub(crate) fn registry_entry<T>(
    tag: &NbtTag,
    registry: &str,
    lookup: impl FnOnce(&str) -> Option<T>,
) -> Decoded<T> {
    identifier(tag).flat_map(|id| {
        id.is_vanilla_then().and_then(lookup).map_or_else(
            || {
                Decoded::error(format!(
                    "Unknown registry key in ResourceKey[minecraft:root / minecraft:{registry}]: {id}"
                ))
            },
            Decoded::Ok,
        )
    })
}

fn block(tag: &NbtTag) -> Decoded<&'static Block> {
    registry_entry(tag, "block", Block::from_registry_key)
}

/// Vanilla `BlockState.FULL_CODEC`; properties fall back to the default value one by one.
fn full_block_state(tag: &NbtTag) -> Decoded<BlockStateId> {
    as_map(tag).flat_map(|map| {
        required(map, "id", block).map(|block| {
            let overrides: Vec<Property> = match map.get("properties") {
                Some(NbtTag::Compound(properties)) => properties
                    .child_tags
                    .iter()
                    .filter_map(|(key, value)| match value {
                        NbtTag::String(value) => Property::from_str_pair(key, value),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            block.apply_properties(block.default_state.id, &overrides)
        })
    })
}

/// Vanilla `BlockParticleOption.BLOCK_STATE_CODEC`.
fn block_state(tag: &NbtTag) -> Decoded<BlockStateId> {
    let by_name = || block(tag).map(|block| block.default_state.id);
    either(either(by_name(), || full_block_state(tag)), by_name)
}

/// Vanilla `Item.CODEC`.
fn item(tag: &NbtTag) -> Decoded<&'static Item> {
    registry_entry(tag, "item", Item::from_registry_key).flat_map(|item| {
        if item == &Item::AIR {
            Decoded::error("Item must not be minecraft:air")
        } else {
            Decoded::Ok(item)
        }
    })
}

/// Vanilla `ItemStackTemplate.CODEC`.
fn item_template(tag: &NbtTag) -> Decoded<ItemStack> {
    let from_map = as_map(tag).flat_map(|map| {
        let count = optional(
            map,
            "count",
            |tag| {
                int(tag).flat_map(|n| {
                    if (1..=99).contains(&n) {
                        Decoded::Ok(n)
                    } else {
                        Decoded::error(format!("Value must be within range [1;99]: {n}"))
                    }
                })
            },
            1,
        );
        let components = optional(
            map,
            "components",
            |components| {
                let mut probe = NbtCompound::new();
                probe.put_string("id", "minecraft:stone".to_string());
                probe.put("components", components.clone());
                ItemStack::read_item_stack_template(&NbtTag::Compound(probe)).map_or_else(
                    || Decoded::error("Invalid item components"),
                    |stack| Decoded::Ok(stack.patch),
                )
            },
            Vec::new(),
        );
        record3(required(map, "id", item), count, components).map(|(item, count, patch)| {
            let mut stack = ItemStack::new(count as u8, item);
            stack.patch = patch;
            stack
        })
    });
    either(from_map, || item(tag).map(|item| ItemStack::new(1, item)))
}

/// Vanilla `VibrationParticleOption.SAFE_POSITION_SOURCE_CODEC`, block sources only.
fn block_position_source(tag: &NbtTag) -> Decoded<BlockPos> {
    as_map(tag).flat_map(|map| {
        required(map, "type", |tag| {
            registry_entry(tag, "position_source_type", |path| match path {
                "block" => Some(PositionSourceType::Block),
                "entity" => Some(PositionSourceType::Entity),
                _ => None,
            })
        })
        .flat_map(|kind| match kind {
            PositionSourceType::Block => required(map, "pos", block_pos),
            PositionSourceType::Entity => Decoded::error("Entity position sources are not allowed"),
        })
    })
}

fn encode_options(particle: Particle, options: &NbtTag) -> Result<Vec<u8>, String> {
    let map = as_map(options).into_result()?;
    let mut out = Vec::new();
    let written = match particle {
        Particle::Block
        | Particle::BlockMarker
        | Particle::FallingDust
        | Particle::DustPillar
        | Particle::BlockCrumble => {
            let state = required(map, "block_state", block_state).into_result()?;
            out.put_var_int(&VarInt(i32::from(state.as_u16())))
        }
        Particle::EntityEffect | Particle::TintedLeaves | Particle::Flash => {
            out.write_i32_be(required(map, "color", argb_color).into_result()?)
        }
        Particle::Dust => {
            let (color, scale) = record2(
                required(map, "color", rgb_color),
                required(map, "scale", scale),
            )
            .into_result()?;
            out.write_i32_be(color)
                .and_then(|()| out.write_f32_be(scale))
        }
        Particle::DustColorTransition => {
            let (from, to, scale) = record3(
                required(map, "from_color", rgb_color),
                required(map, "to_color", rgb_color),
                required(map, "scale", scale),
            )
            .into_result()?;
            out.write_i32_be(from)
                .and_then(|()| out.write_i32_be(to))
                .and_then(|()| out.write_f32_be(scale))
        }
        Particle::Effect | Particle::InstantEffect => {
            let (color, power) = record2(
                optional(map, "color", rgb_color, -1),
                optional(map, "power", float, 1.0),
            )
            .into_result()?;
            out.write_i32_be(color)
                .and_then(|()| out.write_f32_be(power))
        }
        Particle::Geyser | Particle::GeyserPlume => {
            out.write_i32_be(required(map, "water_blocks", positive_int).into_result()?)
        }
        Particle::GeyserBase | Particle::GeyserPoof => {
            let (water_blocks, burst_impulse_base) = record2(
                required(map, "water_blocks", positive_int),
                required(map, "burst_impulse_base", float),
            )
            .into_result()?;
            out.write_i32_be(water_blocks)
                .and_then(|()| out.write_f32_be(burst_impulse_base))
        }
        Particle::DragonBreath => {
            out.write_f32_be(optional(map, "power", float, 1.0).into_result()?)
        }
        Particle::SculkCharge => out.write_f32_be(required(map, "roll", float).into_result()?),
        Particle::Item => {
            let stack = required(map, "item", item_template).into_result()?;
            ItemStackSerializer(Cow::Owned(stack)).write_template0(&mut out, &CURRENT_MC_VERSION)
        }
        Particle::Vibration => {
            let (destination, arrival_in_ticks) = record2(
                required(map, "destination", block_position_source),
                required(map, "arrival_in_ticks", int),
            )
            .into_result()?;
            out.put_var_int(&VarInt(PositionSourceType::Block.to_id()))
                .and_then(|()| out.write_i64_be(destination.as_long()))
                .and_then(|()| out.put_var_int(&VarInt(arrival_in_ticks)))
        }
        Particle::Trail => {
            let ([x, y, z], color, duration) = record3(
                required(map, "target", vec3),
                required(map, "color", rgb_color),
                required(map, "duration", positive_int),
            )
            .into_result()?;
            out.write_f64_be(x)
                .and_then(|()| out.write_f64_be(y))
                .and_then(|()| out.write_f64_be(z))
                .and_then(|()| out.write_i32_be(color))
                .and_then(|()| out.put_var_int(&VarInt(duration)))
        }
        Particle::Shriek => out.put_var_int(&VarInt(required(map, "delay", int).into_result()?)),
        _ => Ok(()),
    };
    written.map_err(|error| error.to_string())?;
    Ok(out)
}

/// Vanilla `Tag.toString` (`StringTagVisitor`).
pub(crate) fn java_string(tag: &NbtTag) -> String {
    let mut out = String::new();
    write_java_string(tag, &mut out);
    out
}

fn write_java_string(tag: &NbtTag, out: &mut String) {
    fn join<T>(out: &mut String, items: &[T], mut write: impl FnMut(&mut String, &T)) {
        for (index, item) in items.iter().enumerate() {
            if index != 0 {
                out.push(',');
            }
            write(out, item);
        }
    }
    let _ = match tag {
        NbtTag::End => write!(out, "END"),
        NbtTag::Byte(v) => write!(out, "{v}b"),
        NbtTag::Short(v) => write!(out, "{v}s"),
        NbtTag::Int(v) => write!(out, "{v}"),
        NbtTag::Long(v) => write!(out, "{v}L"),
        NbtTag::Float(v) => write!(out, "{}f", java_number_to_string(*v)),
        NbtTag::Double(v) => write!(out, "{}d", java_number_to_string(*v)),
        NbtTag::String(v) => quote_and_escape(v, out),
        NbtTag::ByteArray(v) => {
            out.push_str("[B;");
            join(out, v, |out, b| {
                let _ = write!(out, "{b}B");
            });
            write!(out, "]")
        }
        NbtTag::IntArray(v) => {
            out.push_str("[I;");
            join(out, v, |out, i| {
                let _ = write!(out, "{i}");
            });
            write!(out, "]")
        }
        NbtTag::LongArray(v) => {
            out.push_str("[L;");
            join(out, v, |out, l| {
                let _ = write!(out, "{l}L");
            });
            write!(out, "]")
        }
        NbtTag::List(v) => {
            out.push('[');
            join(out, v, |out, tag| write_java_string(tag, out));
            write!(out, "]")
        }
        NbtTag::Compound(compound) => {
            let mut entries: Vec<_> = compound.child_tags.iter().collect();
            entries.sort_by_key(|&(key, _)| key);
            out.push('{');
            join(out, &entries, |out, (key, value)| {
                let unquoted = !key.eq_ignore_ascii_case("true")
                    && !key.eq_ignore_ascii_case("false")
                    && key
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, '.' | '_'))
                    && key
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'));
                if unquoted {
                    out.push_str(key);
                } else {
                    let _ = quote_and_escape(key, out);
                }
                out.push(':');
                write_java_string(value, out);
            });
            write!(out, "}}")
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(input: &str) -> Result<ParticleOptions, String> {
        let mut reader = StringReader::new(input);
        ArgumentType::<crate::source::DummySource>::parse(&ParticleArgumentType, &mut reader)
            .map_err(|error| format!("{:?}", error.message))
    }

    #[test]
    fn dust_options_encode_like_vanilla_stream_codec() {
        let options = parse("minecraft:dust{color:[1.0,0.0,0.0],scale:1.0}").unwrap();
        assert_eq!(
            options.data,
            [0xFF, 0xFF, 0x00, 0x00, 0x3F, 0x80, 0x00, 0x00]
        );
    }

    #[test]
    fn missing_dust_fields_report_last_field_first() {
        let error = parse("dust").unwrap_err();
        assert!(error.contains("No key scale in MapLike[{}]; No key color in MapLike[{}]"));
    }

    #[test]
    fn simple_particles_ignore_options_and_unknown_namespaces_fail() {
        assert!(parse("flame{foo:1b}").unwrap().data.is_empty());
        assert!(parse("foo:flame").is_err());
    }
}
