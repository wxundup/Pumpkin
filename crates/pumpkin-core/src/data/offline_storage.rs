use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use super::player_server::PlayerStorageSession;
use crate::entity::{NBTStorage, player::Player};
use pumpkin_inventory::{
    Inventory, build_equipment_slots,
    entity_equipment::EntityEquipment,
    generic_container_screen_handler::GenericContainerScreenHandler,
    player::{ender_chest_inventory::EnderChestInventory, player_inventory::PlayerInventory},
    screen_handler::{InventoryPlayer, ScreenHandlerFactory, SharedScreenHandler},
};
use pumpkin_nbt::{
    NbtCompound,
    nbt_compress::{read_gzip_compound_tag, write_gzip_compound_tag},
    tag::NbtTag,
};
use pumpkin_util::text::TextComponent;
use uuid::Uuid;

struct Editor {
    ender: bool,
    title: TextComponent,
    path: PathBuf,
    data: Mutex<Option<NbtCompound>>,
    session: Arc<PlayerStorageSession>,
    runtime: tokio::runtime::Handle,
}

pub(super) fn open(
    viewer: &Arc<Player>,
    id: Uuid,
    ender: bool,
    title: TextComponent,
    path: PathBuf,
    session: Arc<PlayerStorageSession>,
) -> bool {
    let Some(server) = viewer.world().server.upgrade() else {
        return false;
    };
    if server.get_player_by_uuid(id).is_some() || path.with_extension("dat.edit").exists() {
        return false;
    }
    let Ok(file) = File::open(&path) else {
        return false;
    };
    let Ok(data) = read_gzip_compound_tag(file) else {
        return false;
    };
    if data
        .get_list(if ender { "EnderItems" } else { "Inventory" })
        .is_none()
    {
        return false;
    }
    let editor = Editor {
        ender,
        title,
        path,
        data: Mutex::new(Some(data)),
        session,
        runtime: server.runtime.clone(),
    };
    viewer.open_handled_screen(&editor, None).is_some()
}

impl ScreenHandlerFactory for Editor {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        viewer: &Arc<PlayerInventory>,
        player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        let mut data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()?;
        let target: Arc<dyn Inventory> = if self.ender {
            let target = Arc::new(EnderChestInventory::new());
            target.read_nbt_non_mut(&data);
            target
        } else {
            let target = Arc::new(PlayerInventory::new(
                Arc::new(Mutex::new(EntityEquipment::new())),
                Arc::new(build_equipment_slots()),
            ));
            target.read_nbt_non_mut(&data);
            target
        };
        let mut handler = GenericContainerScreenHandler::storage_view(
            sync_id,
            viewer,
            target.clone(),
            player.is_spectator(),
        );
        let count = if self.ender {
            EnderChestInventory::INVENTORY_SIZE
        } else {
            PlayerInventory::OFF_HAND_SLOT + 1
        };
        let before = (0..count)
            .map(|slot| target.get_stack(slot).to_nbt())
            .collect::<Vec<_>>();
        let path = self.path.clone();
        let session = self.session.clone();
        let runtime = self.runtime.clone();
        let ender = self.ender;
        handler.save_storage_on_close(move || {
            let changes = before
                .into_iter()
                .enumerate()
                .filter_map(|(slot, old)| {
                    let new = target.get_stack(slot).to_nbt();
                    (new != old).then_some((slot, new))
                })
                .collect::<Vec<_>>();
            if changes.is_empty() {
                return;
            }
            runtime.spawn_blocking(move || {
                update_slots(&mut data, ender, changes);
                if let Err(error) = replace(&path, data) {
                    tracing::error!("Failed to save offline storage {}: {error}", path.display());
                }
                drop(session);
            });
        });
        Some(Arc::new(Mutex::new(handler)))
    }
    fn get_display_name(&self) -> TextComponent {
        self.title.clone()
    }
}

// Preserve unedited stacks verbatim, including components that Pumpkin does not decode.
fn update_slots(data: &mut NbtCompound, ender: bool, changes: Vec<(usize, Option<NbtCompound>)>) {
    let key = if ender { "EnderItems" } else { "Inventory" };
    let mut items = data.get_list(key).unwrap_or_default().to_vec();
    let mut equipment = data.get_compound("equipment").cloned().unwrap_or_default();
    for (slot, new) in changes {
        let (encoded, name) = match slot {
            36 => (100, Some("feet")),
            37 => (101, Some("legs")),
            38 => (102, Some("chest")),
            39 => (103, Some("head")),
            40 => (-106, Some("offhand")),
            _ => (slot as i8, None),
        };
        items.retain(|tag| {
            !tag.extract_compound()
                .and_then(|c| c.get_byte("Slot"))
                .is_some_and(|i| i == encoded || i == slot as i8)
        });
        if let Some(name) = name {
            equipment.child_tags.shift_remove(name);
            if let Some(item) = new.as_ref() {
                equipment.put_compound(name, item.clone());
            }
        }
        if let Some(mut item) = new {
            item.put_byte("Slot", encoded);
            items.push(NbtTag::Compound(item));
        }
    }
    if !ender {
        data.put_compound("equipment", equipment);
    }
    data.put(key, NbtTag::List(items));
}
fn replace(path: &Path, data: NbtCompound) -> io::Result<()> {
    let pending = path.with_extension("dat.edit");
    let file = File::create_new(&pending)?;
    write_gzip_compound_tag(data, &file).map_err(io::Error::other)?;
    file.sync_all()?;
    drop(file);
    fs::rename(pending, path)
}
