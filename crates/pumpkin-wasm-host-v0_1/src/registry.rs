use pumpkin_data::tag::{RegistryKey, get_tag_values};
use pumpkin_wasm_host_common::state::PluginHostState;

use crate::pumpkin::plugin::registry::{Host, TagKind};

/// Whether `id` is in `tag`. Namespaces are optional and `tag` may start with `#`.
#[must_use]
pub fn has_tag(kind: RegistryKey, id: &str, tag: &str) -> bool {
    let tag = tag.strip_prefix('#').unwrap_or(tag);
    let bare_tag = tag.strip_prefix("minecraft:").unwrap_or(tag);
    // The generated maps name vanilla tags with their namespace.
    let values = get_tag_values(kind, tag)
        .or_else(|| get_tag_values(kind, &format!("minecraft:{bare_tag}")))
        .or_else(|| get_tag_values(kind, bare_tag));
    let bare = |name: &'static str| name.strip_prefix("minecraft:").unwrap_or(name);
    let id = id.strip_prefix("minecraft:").unwrap_or(id);
    values.is_some_and(|values| values.iter().any(|value| bare(value) == id))
}

impl Host for PluginHostState {
    fn has_tag(&mut self, kind: TagKind, id: String, tag: String) -> wasmtime::Result<bool> {
        let kind = match kind {
            TagKind::Block => RegistryKey::Block,
            TagKind::Item => RegistryKey::Item,
            TagKind::EntityType => RegistryKey::EntityType,
            TagKind::DamageType => RegistryKey::DamageType,
        };
        Ok(has_tag(kind, &id, &tag))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_found_with_and_without_namespace_and_hash() {
        assert!(has_tag(
            RegistryKey::Item,
            "minecraft:diamond_sword",
            "#minecraft:swords"
        ));
        assert!(has_tag(RegistryKey::Item, "diamond_sword", "swords"));
        assert!(has_tag(
            RegistryKey::Item,
            "diamond_sword",
            "minecraft:swords"
        ));
        assert!(!has_tag(
            RegistryKey::Item,
            "minecraft:diamond_axe",
            "minecraft:swords"
        ));
    }

    #[test]
    fn every_kind_has_its_own_registry() {
        assert!(has_tag(
            RegistryKey::Block,
            "minecraft:campfire",
            "minecraft:campfires"
        ));
        assert!(has_tag(
            RegistryKey::EntityType,
            "minecraft:fireball",
            "minecraft:redirectable_projectile"
        ));
        assert!(has_tag(
            RegistryKey::DamageType,
            "minecraft:explosion",
            "minecraft:is_explosion"
        ));
        assert!(!has_tag(
            RegistryKey::Block,
            "minecraft:diamond_sword",
            "minecraft:swords"
        ));
    }

    #[test]
    fn unknown_names_are_not_tagged() {
        assert!(!has_tag(
            RegistryKey::Item,
            "minecraft:no_such_item",
            "minecraft:swords"
        ));
        assert!(!has_tag(
            RegistryKey::Item,
            "minecraft:diamond_sword",
            "minecraft:no_such_tag"
        ));
    }
}
