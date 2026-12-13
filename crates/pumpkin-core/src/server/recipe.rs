use std::sync::RwLock;

use pumpkin_inventory::crafting::recipe_provider::RecipeProvider;
pub use pumpkin_protocol::codec::recipe::DynamicRecipe;

pub struct RecipeManager {
    dynamic_recipes: RwLock<Vec<DynamicRecipe>>,
    overrides: RwLock<std::collections::BTreeMap<String, Vec<DynamicRecipe>>>,
}

impl Default for RecipeManager {
    fn default() -> Self {
        Self::new()
    }
}

impl RecipeManager {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            dynamic_recipes: RwLock::new(Vec::new()),
            overrides: RwLock::new(std::collections::BTreeMap::new()),
        }
    }

    pub fn add_recipe(&self, recipe: DynamicRecipe) {
        let mut recipes = self
            .dynamic_recipes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        recipes.push(recipe);
    }

    pub fn add_recipes(&self, new_recipes: impl IntoIterator<Item = DynamicRecipe>) {
        let mut recipes = self
            .dynamic_recipes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        recipes.extend(new_recipes);
    }

    pub fn set_recipes(&self, new_recipes: Vec<DynamicRecipe>) {
        let mut recipes = self
            .dynamic_recipes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *recipes = new_recipes;
    }

    pub fn replace_shaped(&self, namespace: String, recipes: Vec<DynamicRecipe>) {
        let mut overrides = self
            .overrides
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if recipes.is_empty() {
            overrides.remove(&namespace);
        } else {
            overrides.insert(namespace, recipes);
        }
    }

    pub fn clear(&self) {
        self.overrides
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        let mut recipes = self
            .dynamic_recipes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        recipes.clear();
    }

    pub fn get_dynamic_recipes_internal(&self) -> Vec<DynamicRecipe> {
        let mut recipes = self
            .overrides
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .flatten()
            .cloned()
            .collect::<Vec<_>>();
        recipes.extend(
            self.dynamic_recipes
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .cloned(),
        );
        recipes
    }
}

impl RecipeProvider for RecipeManager {
    fn replaces_vanilla_result(&self, item: &str) -> bool {
        use pumpkin_protocol::codec::recipe::OwnedCraftingRecipe;
        self.overrides.read().unwrap_or_else(std::sync::PoisonError::into_inner).values().flatten().any(|r|matches!(r,DynamicRecipe::Crafting(OwnedCraftingRecipe::Shaped{result,..}) if result.item_id.trim_start_matches("minecraft:")==item.trim_start_matches("minecraft:")))
    }
    fn get_dynamic_recipes(&self) -> Vec<DynamicRecipe> {
        self.get_dynamic_recipes_internal()
    }
}
