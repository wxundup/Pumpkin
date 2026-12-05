//! The player's recipe book as vanilla saves it under `recipeBook` in the player file.

use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::java::client::play::CRecipeBookSettings;

/// Open and filter keys per book type, in vanilla `RecipeBookType` order.
const SETTING_KEYS: [(&str, &str); 4] = [
    ("isGuiOpen", "isFilteringCraftable"),
    ("isFurnaceGuiOpen", "isFurnaceFilteringCraftable"),
    (
        "isBlastingFurnaceGuiOpen",
        "isBlastingFurnaceFilteringCraftable",
    ),
    ("isSmokerGuiOpen", "isSmokerFilteringCraftable"),
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecipeBook {
    /// `(open, filtering)` per book type, indexed like [`SETTING_KEYS`].
    pub settings: [(bool, bool); 4],
    /// Unlocked recipe ids. Pumpkin shows every recipe, so this only keeps the file intact.
    pub known: Vec<String>,
    /// Unlocked recipes the client has not marked as seen yet. Kept for the same reason.
    pub highlight: Vec<String>,
}

impl RecipeBook {
    #[must_use]
    pub fn from_nbt(nbt: &NbtCompound) -> Self {
        let ids = |name| {
            nbt.get_list(name)
                .unwrap_or_default()
                .iter()
                .filter_map(|tag| tag.extract_string().map(ToString::to_string))
                .collect()
        };
        Self {
            settings: SETTING_KEYS.map(|(open, filtering)| {
                (
                    nbt.get_bool(open).unwrap_or(false),
                    nbt.get_bool(filtering).unwrap_or(false),
                )
            }),
            known: ids("recipes"),
            highlight: ids("toBeDisplayed"),
        }
    }

    #[must_use]
    pub fn to_nbt(&self) -> NbtCompound {
        let mut nbt = NbtCompound::new();
        // Vanilla leaves out settings that are false.
        for ((open_key, filter_key), (open, filtering)) in SETTING_KEYS.iter().zip(self.settings) {
            if open {
                nbt.put_bool(open_key, true);
            }
            if filtering {
                nbt.put_bool(filter_key, true);
            }
        }
        let ids = |list: &[String]| {
            list.iter()
                .map(|id| NbtTag::String(id.as_str().into()))
                .collect()
        };
        nbt.put_list("recipes", ids(&self.known));
        nbt.put_list("toBeDisplayed", ids(&self.highlight));
        nbt
    }

    pub fn set(&mut self, book_type: i32, open: bool, filtering: bool) {
        if let Some(setting) = usize::try_from(book_type)
            .ok()
            .and_then(|i| self.settings.get_mut(i))
        {
            *setting = (open, filtering);
        }
    }

    #[must_use]
    pub const fn settings_packet(&self) -> CRecipeBookSettings {
        let [crafting, furnace, blast_furnace, smoker] = self.settings;
        CRecipeBookSettings {
            crafting_open: crafting.0,
            crafting_filtering: crafting.1,
            furnace_open: furnace.0,
            furnace_filtering: furnace.1,
            blast_furnace_open: blast_furnace.0,
            blast_furnace_filtering: blast_furnace.1,
            smoker_open: smoker.0,
            smoker_filtering: smoker.1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paper_book() -> NbtCompound {
        let mut nbt = NbtCompound::new();
        nbt.put_bool("isGuiOpen", true);
        nbt.put_bool("isFurnaceFilteringCraftable", true);
        nbt.put_bool("isBlastingFurnaceGuiOpen", true);
        nbt.put_bool("isBlastingFurnaceFilteringCraftable", true);
        nbt.put_list(
            "recipes",
            vec![
                NbtTag::String("minecraft:crafting_table".into()),
                NbtTag::String("minecraft:oak_planks".into()),
            ],
        );
        nbt.put_list(
            "toBeDisplayed",
            vec![NbtTag::String("minecraft:oak_planks".into())],
        );
        nbt
    }

    #[test]
    fn reads_the_book_paper_saved() {
        let book = RecipeBook::from_nbt(&paper_book());
        assert_eq!(
            book.settings,
            [(true, false), (false, true), (true, true), (false, false)]
        );
        assert_eq!(
            book.known,
            ["minecraft:crafting_table", "minecraft:oak_planks"]
        );
        assert_eq!(book.highlight, ["minecraft:oak_planks"]);
        let packet = book.settings_packet();
        assert!(packet.crafting_open && packet.furnace_filtering && packet.blast_furnace_open);
        assert!(!packet.smoker_open);
    }

    #[test]
    fn the_book_survives_a_save() {
        let mut book = RecipeBook::from_nbt(&paper_book());
        book.set(3, true, true);
        book.set(7, true, true);
        let saved = book.to_nbt();
        assert_eq!(RecipeBook::from_nbt(&saved), book);
        assert_eq!(saved.get_bool("isSmokerGuiOpen"), Some(true));
        assert_eq!(RecipeBook::from_nbt(&paper_book()).to_nbt(), paper_book());
    }
}
