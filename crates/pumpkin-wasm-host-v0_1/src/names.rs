//! API 0.1 is frozen, so its enums keep the registry order of the version they were generated
//! from. Values cross the boundary by name, because later versions insert entries.

use std::sync::LazyLock;

use pumpkin_data::{
    biome::Biome, data_component::DataComponent, entity::EntityType, particle::Particle,
    sound::Sound,
};

macro_rules! wit {
    ($file:literal) => {
        include_str!(concat!("../../pumpkin-plugin-wit/v0.1/", $file, ".wit"))
    };
}

pub static ENTITY_TYPES: LazyLock<Vec<Option<&EntityType>>> = LazyLock::new(|| {
    resolve(wit!("entity-types"), "entity-type", |name| {
        EntityType::from_name(&name.replace('-', "_"))
    })
});

pub static BIOMES: LazyLock<Vec<Option<&Biome>>> = LazyLock::new(|| {
    resolve(wit!("biomes"), "biome", |name| {
        Biome::from_name(&name.replace('-', "_"))
    })
});

pub static DATA_COMPONENTS: LazyLock<Vec<Option<DataComponent>>> = LazyLock::new(|| {
    resolve(wit!("data-components"), "data-component", |name| {
        (0..=u8::MAX)
            .map_while(DataComponent::try_from_id)
            .find(|component| same_name(component.to_name(), name))
    })
});

pub static PARTICLES: LazyLock<Vec<Option<Particle>>> = LazyLock::new(|| {
    resolve(wit!("particles"), "particle", |name| match name {
        // 26.4 draws a thrown snowball with the `item` particle, which needs an item.
        "item-snowball" => Some(Particle::Snowflake),
        _ => Particle::from_name(&name.replace('-', "_")),
    })
});

pub static SOUNDS: LazyLock<Vec<Option<Sound>>> = LazyLock::new(|| {
    let mut sounds: Vec<_> = Sound::slice()
        .iter()
        .map(|sound| (letters(sound.to_name()), *sound))
        .collect();
    sounds.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    resolve(wit!("sounds"), "sound", |name| {
        let index = sounds
            .binary_search_by(|(sound, _)| sound.as_str().cmp(&letters(name)))
            .ok()?;
        Some(sounds[index].1)
    })
});

/// The server's value for each case of the WIT enum, in the order of the cases.
fn resolve<T>(wit: &str, name: &str, find: impl Fn(&str) -> Option<T>) -> Vec<Option<T>> {
    let header = format!("enum {name} {{");
    wit.lines()
        .map(str::trim)
        .skip_while(|line| *line != header)
        .skip(1)
        .take_while(|line| *line != "}")
        .filter_map(|line| line.strip_suffix(','))
        .map(find)
        .collect()
}

fn same_name(a: &str, b: &str) -> bool {
    letters(a) == letters(b)
}

/// The WIT names turn every separator into `-` and drop the ones before a digit.
fn letters(name: &str) -> String {
    name.strip_prefix("minecraft:")
        .unwrap_or(name)
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn missing<T>(values: &[Option<T>]) -> Vec<usize> {
        (0..values.len()).filter(|i| values[*i].is_none()).collect()
    }

    #[test]
    fn every_wit_case_has_a_server_value() {
        use crate::pumpkin::plugin::{
            biomes::Biome as WitBiome, data_components::DataComponent as WitDataComponent,
            entity_types::EntityType as WitEntityType, particles::Particle as WitParticle,
            sounds::Sound as WitSound,
        };

        assert_eq!(missing(&ENTITY_TYPES), [0; 0]);
        assert_eq!(missing(&BIOMES), [0; 0]);
        assert_eq!(missing(&DATA_COMPONENTS), [0; 0]);
        assert_eq!(missing(&PARTICLES), [0; 0]);
        // 26.4 removed the silent sound.
        assert_eq!(missing(&SOUNDS), [WitSound::IntentionallyEmpty as usize]);

        assert_eq!(
            ENTITY_TYPES[WitEntityType::Zombie as usize],
            Some(&EntityType::ZOMBIE)
        );
        assert_eq!(BIOMES[WitBiome::Plains as usize], Some(&Biome::PLAINS));
        assert_eq!(
            DATA_COMPONENTS[WitDataComponent::CustomName as usize],
            Some(DataComponent::CustomName)
        );
        assert_eq!(
            PARTICLES[WitParticle::HappyVillager as usize],
            Some(Particle::HappyVillager)
        );
        assert_eq!(
            SOUNDS[WitSound::MusicDisc11 as usize],
            Some(Sound::MusicDisc11)
        );
    }
}
