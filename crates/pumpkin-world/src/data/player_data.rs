use crate::world_info::MAXIMUM_SUPPORTED_WORLD_DATA_VERSION;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use std::fs::{File, create_dir_all};
use std::io;
use std::path::PathBuf;
use tracing::{debug, error};
use uuid::Uuid;

/// Manages the storage and retrieval of player data from disk and memory cache.
///
/// This struct provides functions to load and save player data to/from NBT files,
/// with a memory cache to handle player disconnections temporarily.
pub struct PlayerDataStorage {
    /// Path to the directory where player data is stored
    data_path: PathBuf,
    /// Whether player data saving is enabled
    save_enabled: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum PlayerDataError {
    #[error("IO error: {0}")]
    Io(#[from] io::Error),
    #[error("NBT error: {0}")]
    Nbt(String),
}

const STATS_KEY: &str = "Statistics";

impl PlayerDataStorage {
    /// Creates a new `PlayerDataStorage` with the specified data path and cache expiration time.
    pub fn new(data_path: impl Into<PathBuf>, enabled: bool) -> Self {
        let path = data_path.into();
        if !path.exists()
            && let Err(e) = create_dir_all(&path)
        {
            error!(
                "Failed to create player data directory at {}: {e}",
                path.display()
            );
        }

        Self {
            data_path: path,
            save_enabled: enabled,
        }
    }

    #[must_use]
    pub const fn get_data_path(&self) -> &PathBuf {
        &self.data_path
    }

    #[must_use]
    pub const fn is_save_enabled(&self) -> bool {
        self.save_enabled
    }

    pub const fn set_save_enabled(&mut self, enabled: bool) {
        self.save_enabled = enabled;
    }

    #[must_use]
    pub fn get_player_stats_path(&self, uuid: &Uuid) -> PathBuf {
        self.data_path
            .parent()
            .unwrap_or(&self.data_path)
            .join("stats")
            .join(format!("{uuid}.json"))
    }

    /// Vanilla `ServerStatsCounter.parse`.
    fn load_player_stats(&self, uuid: &Uuid) -> io::Result<Option<NbtCompound>> {
        let path = self.get_player_stats_path(uuid);
        if !path.exists() {
            return Ok(None);
        }
        let json: serde_json::Value = serde_json::from_slice(&std::fs::read(&path)?)?;
        let mut stats = NbtCompound::new();
        if let Some(categories) = json.get("stats").and_then(serde_json::Value::as_object) {
            for (category, entries) in categories {
                let mut compound = NbtCompound::new();
                for (name, value) in entries.as_object().into_iter().flatten() {
                    if let Some(value) = value.as_i64().and_then(|v| i32::try_from(v).ok()) {
                        compound.put_int(name, value);
                    }
                }
                stats.put_compound(category, compound);
            }
        }
        Ok(Some(stats))
    }

    /// Vanilla `ServerStatsCounter.save`.
    fn save_player_stats(&self, uuid: &Uuid, stats: &NbtCompound) -> io::Result<()> {
        let mut categories = serde_json::Map::new();
        for (category, tag) in &stats.child_tags {
            if let NbtTag::Compound(entries) = tag {
                let values = entries
                    .child_tags
                    .iter()
                    .filter_map(|(name, value)| match value {
                        NbtTag::Int(value) => Some((name.to_string(), (*value).into())),
                        _ => None,
                    })
                    .collect();
                categories.insert(category.to_string(), serde_json::Value::Object(values));
            }
        }
        let json = serde_json::json!({
            "stats": categories,
            "DataVersion": MAXIMUM_SUPPORTED_WORLD_DATA_VERSION,
        });
        let path = self.get_player_stats_path(uuid);
        if let Some(parent) = path.parent() {
            create_dir_all(parent)?;
        }
        std::fs::write(&path, serde_json::to_string_pretty(&json)?)?;
        Ok(())
    }

    /// Returns the path for a player's data file based on their UUID.
    #[must_use]
    pub fn get_player_data_path(&self, uuid: &Uuid) -> PathBuf {
        self.get_data_path().join(format!("{uuid}.dat"))
    }

    /// Loads player data from NBT file or cache.
    ///
    /// This function first checks if player data exists in the cache.
    /// If not, it attempts to load the data from a .dat file on disk.
    ///
    /// # Arguments
    ///
    /// * `uuid` - The UUID of the player to load data for.
    ///
    /// # Returns
    ///
    /// A Result containing either the player's NBT data or an error.
    pub fn load_player_data(&self, uuid: &Uuid) -> Result<(bool, NbtCompound), PlayerDataError> {
        // If player data saving is disabled, return empty data
        if !self.is_save_enabled() {
            return Ok((false, NbtCompound::new()));
        }

        // If not in cache, load from disk
        let path = self.get_player_data_path(uuid);
        if !path.exists() {
            debug!("No player data file found for {uuid}");
            return Ok((false, NbtCompound::new()));
        }

        let file = match File::open(&path) {
            Ok(file) => file,
            Err(e) => {
                error!("Failed to open player data file for {uuid}: {e}");
                return Err(PlayerDataError::Io(e));
            }
        };

        match pumpkin_nbt::nbt_compress::read_gzip_compound_tag(file) {
            Ok(mut nbt) => {
                debug!("Loaded player data for {uuid} from disk");
                // Like vanilla, a broken stats file costs the stats, not the player.
                match self.load_player_stats(uuid) {
                    Ok(Some(stats)) => match nbt.child_tags.get_mut(STATS_KEY) {
                        Some(NbtTag::Compound(older)) => older.child_tags.extend(stats.child_tags),
                        _ => nbt.put_compound(STATS_KEY, stats),
                    },
                    Ok(None) => {}
                    Err(e) => error!("Failed to read stats for {uuid}: {e}"),
                }
                Ok((true, nbt))
            }
            Err(e) => {
                error!("Failed to read player data for {uuid}: {e}");
                Err(PlayerDataError::Nbt(e.to_string()))
            }
        }
    }

    /// Saves player data to NBT file and updates cache.
    ///
    /// This function saves the player's data to a .dat file on disk and also
    /// updates the in-memory cache with the latest data.
    ///
    /// # Arguments
    ///
    /// * `uuid` - The UUID of the player to save data for.
    /// * `data` - The NBT compound data to save.
    ///
    /// # Returns
    ///
    /// A Result indicating success or the error that occurred.
    pub fn save_player_data(
        &self,
        uuid: &Uuid,
        mut data: NbtCompound,
    ) -> Result<(), PlayerDataError> {
        // Skip saving if disabled in config
        if !self.is_save_enabled() {
            return Ok(());
        }

        if let Some(NbtTag::Compound(stats)) = data.child_tags.shift_remove(STATS_KEY)
            && let Err(e) = self.save_player_stats(uuid, &stats)
        {
            error!("Failed to save stats for {uuid}: {e}");
        }

        let path = self.get_player_data_path(uuid);

        // Ensure parent directory exists
        if let Some(parent) = path.parent()
            && let Err(e) = create_dir_all(parent)
        {
            error!("Failed to create player data directory for {uuid}: {e}");
            return Err(PlayerDataError::Io(e));
        }

        // Create the file and write directly with GZip compression
        match File::create(&path) {
            Ok(file) => {
                if let Err(e) = pumpkin_nbt::nbt_compress::write_gzip_compound_tag(data, file) {
                    error!("Failed to write compressed player data for {uuid}: {e}");
                    Err(PlayerDataError::Nbt(e.to_string()))
                } else {
                    debug!("Saved player data for {uuid} to disk");
                    Ok(())
                }
            }
            Err(e) => {
                error!("Failed to create player data file for {uuid}: {e}");
                Err(PlayerDataError::Io(e))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_live_in_the_vanilla_stats_file() {
        let dir = tempfile::tempdir().unwrap();
        let storage = PlayerDataStorage::new(dir.path().join("data"), true);
        let uuid = Uuid::new_v4();
        let stats_path = dir.path().join("stats").join(format!("{uuid}.json"));
        std::fs::create_dir_all(stats_path.parent().unwrap()).unwrap();
        std::fs::write(
            &stats_path,
            r#"{"stats":{"minecraft:custom":{"minecraft:play_time":4000}},"DataVersion":5023}"#,
        )
        .unwrap();
        let mut player = NbtCompound::new();
        player.put_int("DataVersion", 5023);
        storage.save_player_data(&uuid, player).unwrap();
        let (found, mut loaded) = storage.load_player_data(&uuid).unwrap();
        assert!(found);
        let stats = loaded.get_compound(STATS_KEY).unwrap();
        assert_eq!(
            stats
                .get_compound("minecraft:custom")
                .unwrap()
                .get_int("minecraft:play_time"),
            Some(4000)
        );

        let mut custom = NbtCompound::new();
        custom.put_int("minecraft:play_time", 4100);
        let mut stats = NbtCompound::new();
        stats.put_compound("minecraft:custom", custom);
        loaded.put_compound(STATS_KEY, stats);
        storage.save_player_data(&uuid, loaded).unwrap();

        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&stats_path).unwrap()).unwrap();
        assert_eq!(
            saved["stats"]["minecraft:custom"]["minecraft:play_time"],
            4100
        );
        assert_eq!(saved["DataVersion"], MAXIMUM_SUPPORTED_WORLD_DATA_VERSION);
        let (_, reloaded) = storage.load_player_data(&uuid).unwrap();
        assert!(reloaded.get_int("DataVersion").is_some());
    }

    #[test]
    fn older_pumpkin_stats_load_beside_the_stats_file() {
        let dir = tempfile::tempdir().unwrap();
        let storage = PlayerDataStorage::new(dir.path().join("data"), true);
        let uuid = Uuid::new_v4();
        let mut older = NbtCompound::new();
        older.put_int("8:23", 7);
        let mut player = NbtCompound::new();
        player.put_compound(STATS_KEY, older);
        let file = File::create(storage.get_player_data_path(&uuid)).unwrap();
        pumpkin_nbt::nbt_compress::write_gzip_compound_tag(player, file).unwrap();
        std::fs::create_dir_all(dir.path().join("stats")).unwrap();
        std::fs::write(
            storage.get_player_stats_path(&uuid),
            r#"{"stats":{"minecraft:custom":{"minecraft:jump":100}},"DataVersion":5023}"#,
        )
        .unwrap();

        let (_, loaded) = storage.load_player_data(&uuid).unwrap();
        let stats = loaded.get_compound(STATS_KEY).unwrap();
        assert_eq!(stats.get_int("8:23"), Some(7));
        assert_eq!(
            stats
                .get_compound("minecraft:custom")
                .unwrap()
                .get_int("minecraft:jump"),
            Some(100)
        );
    }

    #[test]
    fn a_broken_stats_file_keeps_the_player() {
        let dir = tempfile::tempdir().unwrap();
        let storage = PlayerDataStorage::new(dir.path().join("data"), true);
        let uuid = Uuid::new_v4();
        storage.save_player_data(&uuid, NbtCompound::new()).unwrap();
        std::fs::create_dir_all(dir.path().join("stats")).unwrap();
        std::fs::write(storage.get_player_stats_path(&uuid), "{not json").unwrap();
        let (found, loaded) = storage.load_player_data(&uuid).unwrap();
        assert!(found);
        assert!(loaded.get_compound(STATS_KEY).is_none());
    }
}
