use std::collections::HashMap;
use std::fs;
use std::path::Path;

use std::sync::Arc;

use pumpkin_command::string_reader::StringReader;
use pumpkin_data::translation;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::identifier::Identifier;
use pumpkin_util::text::TextComponent;

/// Parses a plain function line, vanilla `CommandFunction.parseCommand`.
pub type CommandCheck<'a> = &'a dyn Fn(&str) -> Result<(), String>;

pub fn load_test_functions<S: std::hash::BuildHasher>(
    functions: &mut HashMap<String, Vec<String>, S>,
    check: CommandCheck<'_>,
) -> usize {
    let before = functions.len();
    for &id in pumpkin_data::test_function::all_test_function_names() {
        if let Some(content) = pumpkin_data::test_function::get_test_function_source(id) {
            insert_function(functions, id.to_owned(), content, check);
        }
    }
    functions.len() - before
}

fn insert_function<S: std::hash::BuildHasher>(
    functions: &mut HashMap<String, Vec<String>, S>,
    id: String,
    content: &str,
    check: CommandCheck<'_>,
) {
    match parse_function_content(content, check) {
        Ok(lines) => {
            functions.insert(id, lines);
        }
        Err(error) => tracing::error!("Failed to load function {id}: {error}"),
    }
}

/// Vanilla `CommandFunction.fromLines`, minus parsing the commands themselves. Macro lines keep
/// their `$`.
fn parse_function_content(content: &str, check: CommandCheck<'_>) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    let mut input = content.lines().enumerate();
    while let Some((index, raw)) = input.next() {
        let line_number = index + 1;
        let mut line = raw.trim().to_string();
        while line.ends_with('\\') {
            line.pop();
            let Some((_, next)) = input.next() else {
                return Err("Line continuation at end of file".to_string());
            };
            line.push_str(next.trim());
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('/') {
            if rest.starts_with('/') {
                return Err(format!(
                    "Unknown or invalid command '{line}' on line {line_number} (if you intended to make a comment, use '#' not '//')"
                ));
            }
            let name = rest
                .split(|c: char| !StringReader::is_allowed_in_unquoted_string(c))
                .next()
                .unwrap_or_default();
            return Err(format!(
                "Unknown or invalid command '{line}' on line {line_number} (did you mean '{name}'? Do not use a preceding forwards slash.)"
            ));
        }
        if let Some(macro_line) = line.strip_prefix('$') {
            parse_template(macro_line).map_err(|error| {
                format!("Can't parse function line {line_number}: '{macro_line}': {error}")
            })?;
        } else {
            check(&line).map_err(|error| {
                format!("Whilst parsing command on line {line_number}: {error}")
            })?;
        }
        lines.push(line);
    }
    Ok(lines)
}

/// Vanilla `StringTemplate.fromString`: the literal segments around each `$(variable)`.
pub(super) fn parse_template(input: &str) -> Result<(Vec<&str>, Vec<&str>), String> {
    let mut segments = Vec::new();
    let mut variables = Vec::new();
    let mut start = 0;
    let mut search = 0;
    while let Some(offset) = input[search..].find('$') {
        let index = search + offset;
        if input[index + 1..].starts_with('(') {
            segments.push(&input[start..index]);
            let Some(end) = input[index + 1..].find(')').map(|end| index + 1 + end) else {
                return Err("Unterminated macro variable".to_string());
            };
            let variable = &input[index + 2..end];
            if !variable.chars().all(|c| c.is_alphanumeric() || c == '_') {
                return Err(format!("Invalid macro variable name '{variable}'"));
            }
            variables.push(variable);
            start = end + 1;
            search = start;
        } else {
            search = index + 1;
        }
    }
    if start == 0 {
        return Err("No variables in macro".to_string());
    }
    if start != input.len() {
        segments.push(&input[start..]);
    }
    Ok((segments, variables))
}

/// Vanilla `MacroFunction.instantiate`. A function without macro lines ignores `arguments`.
pub fn instantiate(
    id: &str,
    lines: &Arc<[String]>,
    arguments: Option<&NbtCompound>,
) -> Result<Arc<[String]>, TextComponent> {
    if !lines.iter().any(|line| line.starts_with('$')) {
        return Ok(Arc::clone(lines));
    }
    let Some(arguments) = arguments else {
        return Err(TextComponent::translate_cross(
            translation::java::COMMANDS_FUNCTION_ERROR_MISSING_ARGUMENTS,
            translation::java::COMMANDS_FUNCTION_ERROR_MISSING_ARGUMENTS,
            [TextComponent::text(id.to_string())],
        ));
    };
    let mut values = HashMap::new();
    let mut instantiated = Vec::with_capacity(lines.len());
    for line in lines.iter() {
        let Some(Ok((segments, variables))) = line.strip_prefix('$').map(parse_template) else {
            instantiated.push(line.clone());
            continue;
        };
        let mut command = String::new();
        for (index, variable) in variables.iter().enumerate() {
            if !values.contains_key(variable) {
                let Some(tag) = arguments.get(variable) else {
                    return Err(TextComponent::translate_cross(
                        translation::java::COMMANDS_FUNCTION_ERROR_MISSING_ARGUMENT,
                        translation::java::COMMANDS_FUNCTION_ERROR_MISSING_ARGUMENT,
                        [
                            TextComponent::text(id.to_string()),
                            TextComponent::text((*variable).to_string()),
                        ],
                    ));
                };
                values.insert(*variable, stringify(tag));
            }
            command.push_str(segments[index]);
            command.push_str(&values[variable]);
        }
        if segments.len() > variables.len() {
            command.push_str(segments[variables.len()]);
        }
        instantiated.push(command);
    }
    Ok(instantiated.into())
}

/// Vanilla `MacroFunction.stringify`.
fn stringify(tag: &NbtTag) -> String {
    match tag {
        NbtTag::Float(value) => format_decimal(f64::from(*value)),
        NbtTag::Double(value) => format_decimal(*value),
        NbtTag::Byte(value) => value.to_string(),
        NbtTag::Short(value) => value.to_string(),
        NbtTag::Long(value) => value.to_string(),
        NbtTag::String(value) => value.to_string(),
        tag => tag.to_string(),
    }
}

/// Vanilla `MacroFunction.DECIMAL_FORMAT`, `new DecimalFormat("#")` with 15 fraction digits: the
/// shortest round-trip digits rounded half-even, no exponent and no leading zero.
fn format_decimal(value: f64) -> String {
    const MAX_FRACTION_DIGITS: i32 = 15;
    let sign = if value < 0.0 { "-" } else { "" };
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return format!("{sign}\u{221e}");
    }
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let mut digits: Vec<u8> = mantissa.bytes().filter(u8::is_ascii_digit).collect();
    let mut point = exponent.parse::<i32>().unwrap_or(0) + 1;
    let keep = point + MAX_FRACTION_DIGITS;
    // ponytail: ties are decided on the shortest digits; Java also consults whether those digits
    // were exact, which only matters for a 5 exactly at the 16th fraction digit.
    if keep < 0 {
        digits.clear();
    } else if digits.len() > keep as usize {
        let keep = keep as usize;
        let tail = &digits[keep..];
        let previous_odd = keep > 0 && (digits[keep - 1] - b'0') % 2 == 1;
        let round_up = tail[0] > b'5'
            || (tail[0] == b'5' && (tail[1..].iter().any(|&d| d != b'0') || previous_odd));
        digits.truncate(keep);
        if round_up {
            let mut carry = true;
            for digit in digits.iter_mut().rev() {
                if *digit == b'9' {
                    *digit = b'0';
                } else {
                    *digit += 1;
                    carry = false;
                    break;
                }
            }
            if carry {
                digits.insert(0, b'1');
                point += 1;
            }
        }
    }
    while digits.last() == Some(&b'0') {
        digits.pop();
    }
    if digits.is_empty() {
        return format!("{sign}0");
    }
    let mut text = sign.to_string();
    if point <= 0 {
        text.push('.');
        text.extend(std::iter::repeat_n('0', point.unsigned_abs() as usize));
        text.extend(digits.iter().map(|&d| char::from(d)));
    } else {
        let point = point as usize;
        for index in 0..point.max(digits.len()) {
            if index == point {
                text.push('.');
            }
            text.push(digits.get(index).map_or('0', |&d| char::from(d)));
        }
    }
    text
}

pub fn load_functions_from_dir<S: std::hash::BuildHasher>(
    namespace: &str,
    function_dir: &Path,
    functions: &mut HashMap<String, Vec<String>, S>,
    check: CommandCheck<'_>,
) {
    if !function_dir.is_dir() {
        return;
    }
    load_functions_recursive(namespace, function_dir, function_dir, functions, check);
}

fn load_functions_recursive<S: std::hash::BuildHasher>(
    namespace: &str,
    base_dir: &Path,
    current_dir: &Path,
    functions: &mut HashMap<String, Vec<String>, S>,
    check: CommandCheck<'_>,
) {
    let Ok(entries) = fs::read_dir(current_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            load_functions_recursive(namespace, base_dir, &path, functions, check);
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mcfunction"))
            && let Ok(rel_path) = path.strip_prefix(base_dir)
        {
            let mut stem_path = rel_path.to_string_lossy().to_string();
            if let Some(s) = stem_path.strip_suffix(".mcfunction") {
                stem_path = s.to_string();
            }
            // Convert Windows backslashes to forward slashes if any
            let stem_path = stem_path.replace('\\', "/");
            let function_id = format!("{namespace}:{stem_path}");
            if let Ok(content) = fs::read_to_string(&path) {
                insert_function(functions, function_id, &content, check);
            }
        }
    }
}

/// One `values` entry of a tag file, vanilla `TagEntry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagEntry {
    id: String,
    tag: bool,
    required: bool,
    source: String,
}

impl std::fmt::Display for TagEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let prefix = if self.tag { "#" } else { "" };
        let suffix = if self.required { "" } else { "?" };
        write!(f, "{prefix}{}{suffix}", self.id)
    }
}

impl TagEntry {
    fn parse(value: &serde_json::Value, source: &str) -> Option<Self> {
        let (raw, required) = match value {
            serde_json::Value::String(raw) => (raw.as_str(), true),
            serde_json::Value::Object(entry) => (
                entry.get("id")?.as_str()?,
                match entry.get("required") {
                    None => true,
                    Some(required) => required.as_bool()?,
                },
            ),
            _ => return None,
        };
        let (tag, raw) = raw
            .strip_prefix('#')
            .map_or((false, raw), |raw| (true, raw));
        let id = Identifier::try_from(raw).ok()?.to_string();
        Some(Self {
            id,
            tag,
            required,
            source: source.to_owned(),
        })
    }
}

pub fn load_function_tags_from_dir<S: std::hash::BuildHasher>(
    pack_id: &str,
    namespace: &str,
    tags_dir: &Path,
    function_tags: &mut HashMap<String, Vec<TagEntry>, S>,
) {
    let function_tags_dir = tags_dir.join("function");
    let function_tags_dir_plural = tags_dir.join("functions");
    for dir in [&function_tags_dir, &function_tags_dir_plural] {
        if dir.is_dir() {
            load_tags_recursive(pack_id, namespace, dir, dir, function_tags);
        }
    }
}

fn load_tags_recursive<S: std::hash::BuildHasher>(
    pack_id: &str,
    namespace: &str,
    base_dir: &Path,
    current_dir: &Path,
    tags: &mut HashMap<String, Vec<TagEntry>, S>,
) {
    let Ok(entries) = fs::read_dir(current_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            load_tags_recursive(pack_id, namespace, base_dir, &path, tags);
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            && let Ok(rel_path) = path.strip_prefix(base_dir)
        {
            let mut stem_path = rel_path.to_string_lossy().to_string();
            if let Some(s) = stem_path.strip_suffix(".json") {
                stem_path = s.to_string();
            }
            let stem_path = stem_path.replace('\\', "/");
            let tag_id = format!("{namespace}:{stem_path}");
            let Some((replace, values)) = super::read_json_file(&path)
                .ok()
                .and_then(|content| serde_json::from_str::<serde_json::Value>(&content).ok())
                .and_then(|file| {
                    let replace = match file.get("replace") {
                        None => false,
                        Some(replace) => replace.as_bool()?,
                    };
                    let values = file
                        .get("values")?
                        .as_array()?
                        .iter()
                        .map(|value| TagEntry::parse(value, pack_id))
                        .collect::<Option<Vec<_>>>()?;
                    Some((replace, values))
                })
            else {
                tracing::error!(
                    "Couldn't read tag list {tag_id} from {namespace}:tags/{}/{stem_path}.json in data pack {pack_id}",
                    base_dir.file_name().unwrap_or_default().to_string_lossy()
                );
                continue;
            };
            let contents = tags.entry(tag_id).or_default();
            if replace {
                contents.clear();
            }
            contents.extend(values);
        }
    }
}

/// Vanilla `TagLoader.build`: nested tags are resolved first, values keep their first position,
/// and a tag missing a required reference is not loaded at all.
pub fn build_function_tags<S: std::hash::BuildHasher, T>(
    entries: &HashMap<String, Vec<TagEntry>, S>,
    functions: &HashMap<String, T, S>,
) -> HashMap<String, Vec<String>> {
    fn build<S: std::hash::BuildHasher, T>(
        id: &str,
        entries: &HashMap<String, Vec<TagEntry>, S>,
        functions: &HashMap<String, T, S>,
        built: &mut HashMap<String, Option<Vec<String>>>,
    ) {
        if built.contains_key(id) {
            return;
        }
        // A tag that reaches itself again is missing that reference, like a dependency cycle.
        built.insert(id.to_string(), None);
        let mut values: Vec<String> = Vec::new();
        let mut missing = Vec::new();
        for entry in &entries[id] {
            let found = if entry.tag {
                if entries.contains_key(&entry.id) {
                    build(&entry.id, entries, functions, built);
                }
                built.get(&entry.id).cloned().flatten()
            } else {
                functions
                    .contains_key(&entry.id)
                    .then(|| vec![entry.id.clone()])
            };
            match found {
                Some(found) => {
                    for value in found {
                        if !values.contains(&value) {
                            values.push(value);
                        }
                    }
                }
                None if entry.required => {
                    missing.push(format!("{entry} (from {})", entry.source));
                }
                None => {}
            }
        }
        if missing.is_empty() {
            built.insert(id.to_string(), Some(values));
        } else {
            tracing::error!(
                "Couldn't load tag {id} as it is missing following references: {}",
                missing.join(", ")
            );
        }
    }

    let mut built = HashMap::new();
    for id in entries.keys() {
        build(id, entries, functions, &mut built);
    }
    built
        .into_iter()
        .filter_map(|(id, values)| Some((id, values?)))
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn parse_mcfunction_content() {
        let content =
            "# This is a comment\nsay Hello \\\n  world\n\n# Another comment\n$give @p $(item) 5\n";
        assert_eq!(
            super::parse_function_content(content, &|_| Ok(())),
            Ok(vec![
                "say Hello world".to_string(),
                "$give @p $(item) 5".to_string()
            ])
        );
        assert_eq!(
            super::parse_function_content("/give @p diamond 1", &|_| Ok(())),
            Err("Unknown or invalid command '/give @p diamond 1' on line 1 (did you mean 'give'? Do not use a preceding forwards slash.)".to_string())
        );
        assert!(super::parse_function_content("$say no variables", &|_| Ok(())).is_err());
    }

    #[test]
    fn macro_decimals_match_vanilla() {
        for (value, expected) in [
            (f64::from(0.1f32), ".100000001490116"),
            (f64::from(1e20f32), "100000002004087730000"),
            (1.5, "1.5"),
            (0.123_456_789_012_345_68, ".123456789012346"),
            (-0.0, "0"),
            (-2.5, "-2.5"),
        ] {
            assert_eq!(super::format_decimal(value), expected, "{value}");
        }
    }
}
