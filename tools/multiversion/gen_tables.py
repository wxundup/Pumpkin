#!/usr/bin/env python3
"""Builds the id tables that let an older Java client play on this server.

Input is Mojang's own data: the data generator output of the server jar of each version,
made with `java -DbundlerMainClass=net.minecraft.data.Main -jar server.jar --reports --server --output gen`.

usage: gen_tables.py <gen dir of the server version> <gen dir of the client version> <client version names> <out.rs>

The names are those of every release with the client's protocol number, separated by commas.
"""
import json
import os
import re
import struct
import sys

new_dir, old_dir, old_name, out_path = sys.argv[1:5]


def report(root, name):
    with open(os.path.join(root, "reports", name)) as f:
        return json.load(f)


new_reg, old_reg = report(new_dir, "registries.json"), report(old_dir, "registries.json")
new_blocks, old_blocks = report(new_dir, "blocks.json"), report(old_dir, "blocks.json")
new_packets, old_packets = report(new_dir, "packets.json"), report(old_dir, "packets.json")

COLORS = "white orange magenta light_blue yellow lime pink gray light_gray cyan purple blue brown green red black".split()

# Stand-ins for things the older client does not have. Shape comes first for blocks, so the
# older client collides the way the server expects. First rule that names an existing entry wins.
RENAMES = [
    # Command argument parsers that 26.4 gave other names.
    (r"^minecraft:(bool|double|float|integer|long)$", r"brigadier:\1"),
    # 26.4 content.
    (r"^minecraft:brittle_ice$", "minecraft:ice"),
    (r"^minecraft:(?:calcite_pillar|polished_calcite)$", "minecraft:calcite"),
    (r"^minecraft:polished_calcite_bricks$", "minecraft:polished_diorite"),
    (r"^minecraft:(?:polished_)?calcite(?:_brick)?_(slab|stairs|wall)$", r"minecraft:diorite_\1"),
    (r"^minecraft:(?:chiseled_packed_ice|packed_ice_bricks)$", "minecraft:packed_ice"),
    (r"^minecraft:packed_ice_brick_(slab|stairs|wall)$", r"minecraft:prismarine_\1"),
    (r"^minecraft:snow_bricks$", "minecraft:snow_block"),
    (r"^minecraft:snow_brick_wall$", "minecraft:diorite_wall"),
    (r"^minecraft:snow_brick_(slab|stairs)$", r"minecraft:smooth_quartz_\1"),
    (r"^minecraft:chiseled_soulshale$", "minecraft:chiseled_polished_blackstone"),
    (r"^minecraft:ice_crystal$", "minecraft:amethyst_cluster"),
    (r"^minecraft:icicle$", "minecraft:pointed_dripstone"),
    (r"^minecraft:frostbite_spawn_egg$", "minecraft:stray_spawn_egg"),
    (r"^minecraft:frostbite$", "minecraft:zombie"),
    (r"^minecraft:ice_ball$", "minecraft:snowball"),
    (r"^minecraft:music_disc_flurry$", "minecraft:music_disc_13"),
    (r"^minecraft:freezing$", "minecraft:snowflake"),
    (r"^minecraft:freezing$", "minecraft:slowness"),
    (r"^minecraft:long_freezing$", "minecraft:long_slowness"),
    (r"^minecraft:jukebox$", "minecraft:generic_9x3"),
    (r"^minecraft:block\.(?:[a-z]+_)?ice\.(.*)$", r"minecraft:block.glass.\1"),
    (r"^minecraft:block\.ice_crystal\.(.*)$", r"minecraft:block.amethyst_cluster.\1"),
    (r"^minecraft:block\.icicle\.(.*)$", r"minecraft:block.pointed_dripstone.\1"),
    (r"^minecraft:block\.chiseled_soulshale\.(.*)$", r"minecraft:block.stone.\1"),
    (r"^minecraft:entity\.chicken_picky\.step$", "minecraft:entity.chicken.step"),
    (r"^minecraft:entity\.ice_ball\.throw$", "minecraft:entity.snowball.throw"),
    (r"^minecraft:entity\.ice_ball\.break$", "minecraft:block.glass.break"),
    (r"^minecraft:entity\.frostbite\.throw$", "minecraft:entity.snowball.throw"),
    (r"^minecraft:entity\.(?:frostbite|drowned)\.(.*)$", r"minecraft:entity.husk.\1"),
    (r"^minecraft:entity\.parrot\.imitate\.frostbite$", "minecraft:entity.parrot.imitate.husk"),
    (r"^minecraft:(?:[a-z_]+)_(?:concrete|wool)_slab$", "minecraft:smooth_stone_slab"),
    (r"^minecraft:(?:[a-z_]+)_(?:concrete|wool)_stairs$", "minecraft:stone_stairs"),
    (r"^minecraft:(?:red|orange|yellow)_poplar_leaves$", "minecraft:birch_leaves"),
    (r"^minecraft:(?:red|orange|yellow)_poplar_leaves$", "minecraft:pale_oak_leaves"),
    (r"^minecraft:(.*)poplar(.*)$", r"minecraft:\1birch\2"),
    (r"^minecraft:red_shrub$", "minecraft:dead_bush"),
    # 26.2 content for 26.1 clients: cinnabar as red sandstone, sulfur as sandstone.
    (r"^minecraft:(?:polished_)?cinnabar(?:_brick)?_(slab|stairs|wall)$", r"minecraft:red_sandstone_\1"),
    (r"^minecraft:(?:polished_)?sulfur(?:_brick)?_(slab|stairs|wall)$", r"minecraft:sandstone_\1"),
    (r"^minecraft:chiseled_cinnabar$", "minecraft:chiseled_red_sandstone"),
    (r"^minecraft:chiseled_sulfur$", "minecraft:chiseled_sandstone"),
    (r"^minecraft:polished_cinnabar$", "minecraft:smooth_red_sandstone"),
    (r"^minecraft:polished_sulfur$", "minecraft:smooth_sandstone"),
    (r"^minecraft:cinnabar_bricks$", "minecraft:cut_red_sandstone"),
    (r"^minecraft:sulfur_bricks$", "minecraft:cut_sandstone"),
    (r"^minecraft:cinnabar$", "minecraft:red_sandstone"),
    (r"^minecraft:(?:potent_)?sulfur$", "minecraft:sandstone"),
    (r"^minecraft:sulfur_spike$", "minecraft:pointed_dripstone"),
    (r"^minecraft:music_disc_bounce$", "minecraft:music_disc_13"),
    (r"^minecraft:sulfur_cube_bucket$", "minecraft:bucket"),
    (r"^minecraft:sulfur_cube_spawn_egg$", "minecraft:slime_spawn_egg"),
    (r"^minecraft:noxious_gas(?:_cloud)?$", "minecraft:sneeze"),
    (r"^minecraft:sulfur_bubbles$", "minecraft:bubble_pop"),
    (r"^minecraft:sulfur_cube_goo$", "minecraft:item_slime"),
    (r"^minecraft:team_color$", "minecraft:color"),
    # The same component under its 26.2 name.
    (r"^minecraft:attack_animation$", "minecraft:swing_animation"),
    (r"^minecraft:shelf_mushroom$", "minecraft:brown_mushroom"),
    (r"^minecraft:straw_bed$", "minecraft:yellow_bed"),
    (r"^minecraft:([a-z_]+)_cushion$", r"minecraft:\1_carpet"),
    (r"^minecraft:[a-z_]+_map$", "minecraft:filled_map"),
    # Shown as an item display that holds a carpet of the cushion's colour.
    (r"^minecraft:cushion$", "minecraft:item_display"),
    (r"^minecraft:block\.poplar_leaves\.(.*)$", r"minecraft:block.cherry_leaves.\1"),
    (r"^minecraft:block\.poplar_leaves\.ambient$", "minecraft:intentionally_empty"),
    (r"^minecraft:block\.red_shrub\.(.*)$", r"minecraft:block.grass.\1"),
    (r"^minecraft:block\.shelf_mushroom\.bounce$", "minecraft:block.slime_block.fall"),
    (r"^minecraft:block\.shelf_mushroom\.(.*)$", r"minecraft:block.fungus.\1"),
    (r"^minecraft:block\.straw_bed\.break_leave$", "minecraft:block.grass.break"),
    (r"^minecraft:block\.straw_bed\.(.*)$", r"minecraft:block.grass.\1"),
    (r"^minecraft:entity\.cushion\.(?:break|place)$", "minecraft:block.wool.place"),
    (r"^minecraft:entity\.cushion\..*$", "minecraft:block.wool.step"),
    (r"^minecraft:(?:abandoned_camp|mineshaft)$", "minecraft:red_x"),
    (r"^minecraft:ancient_city$", "minecraft:trial_chambers"),
    (r"^minecraft:desert_pyramid$", "minecraft:village_desert"),
    (r"^minecraft:ocean_ruin_warm$", "minecraft:monument"),
    # Any other sound the client lacks is silent. Only sound names have dots.
    (r"^minecraft:[a-z_0-9]+\.[a-z_0-9.]+$", "minecraft:intentionally_empty"),
]
# Registries where an entry without a stand-in is dropped instead of failing the build.
DROP_OK = {"minecraft:data_component_type", "minecraft:custom_stat", "minecraft:command_argument_type",
           "minecraft:attribute", "minecraft:block_entity_type", "minecraft:entity_type", "minecraft:particle_type"}


def stand_in(name, old_entries):
    for pattern, repl in RENAMES:
        if re.match(pattern, name):
            candidate = re.sub(pattern, repl, name)
            if candidate in old_entries:
                return candidate
    return None


def ids(reg, key):
    return {name: e["protocol_id"] for name, e in reg.get(key, {}).get("entries", {}).items()}


def forward(key):
    """new id -> old id, None where the entry is dropped."""
    new, old = ids(new_reg, key), ids(old_reg, key)
    table = [None] * len(new)
    for name, nid in new.items():
        if name in old:
            table[nid] = old[name]
        else:
            sub = stand_in(name, old)
            if sub is None and key not in DROP_OK:
                sys.exit(f"no stand-in for {key} {name}")
            table[nid] = old[sub] if sub else None
    return table


def reverse(key):
    """old id -> new id. Entries the server dropped map to None."""
    new, old = ids(new_reg, key), ids(old_reg, key)
    table = [None] * len(old)
    for name, oid in old.items():
        table[oid] = new.get(name)
    return table


def state_table():
    old_names = set(old_blocks)
    count = 1 + max(s["id"] for b in new_blocks.values() for s in b["states"])
    table = [None] * count
    inexact = 0
    for name, block in new_blocks.items():
        target = name if name in old_names else stand_in(name, old_names)
        if target is None:
            sys.exit(f"no stand-in for block {name}")
        old_states = old_blocks[target]["states"]
        default = next(s for s in old_states if s.get("default"))
        for state in block["states"]:
            props = state.get("properties", {})
            best, best_score = default, -1
            for cand in old_states:
                cprops = cand.get("properties", {})
                score = sum(1 for k, v in cprops.items() if props.get(k) == v)
                if score > best_score:
                    best, best_score = cand, score
            if best_score != len(best.get("properties", {})):
                inexact += 1
            table[state["id"]] = best["id"]
    print(f"block states: {count}, without an exact property match: {inexact}", file=sys.stderr)
    return table


def runs(table):
    """Packs a table into (first source id, count, first target id) runs of consecutive ids."""
    out = []
    for src, dst in enumerate(table):
        if dst is None:
            continue
        if out and out[-1][0] + out[-1][1] == src and out[-1][2] + out[-1][1] == dst:
            out[-1][1] += 1
        else:
            out.append([src, 1, dst])
    return out


def packet_table(state, direction, src, dst):
    a = {n: e["protocol_id"] for n, e in src.get(state, {}).get(direction, {}).items()}
    b = {n: e["protocol_id"] for n, e in dst.get(state, {}).get(direction, {}).items()}
    table = [-1] * len(a)
    for name, pid in a.items():
        table[pid] = b.get(name, -1)
    return table


def nbt_payload(value):
    """Network NBT for a registry entry read from Mojang's JSON."""
    if isinstance(value, bool):
        return 1, struct.pack(">b", value)
    if isinstance(value, int):
        return 3, struct.pack(">i", value)
    if isinstance(value, float):
        return 5, struct.pack(">f", value)
    if isinstance(value, str):
        raw = value.encode()
        return 8, struct.pack(">H", len(raw)) + raw
    if isinstance(value, list):
        items = [nbt_payload(v) for v in value]
        kinds = {k for k, _ in items}
        if len(kinds) > 1:
            # A list of mixed numbers is a list of floats in Mojang's data.
            items = [nbt_payload(float(v)) for v in value]
        kind = items[0][0] if items else 0
        return 9, struct.pack(">bi", kind, len(items)) + b"".join(p for _, p in items)
    if isinstance(value, dict):
        out = b""
        for k, v in value.items():
            kind, payload = nbt_payload(v)
            raw = k.encode()
            out += struct.pack(">bH", kind, len(raw)) + raw + payload
        return 10, out + b"\0"
    sys.exit(f"cannot write {value!r} as NBT")


def registry_entries(root, registry):
    base = os.path.join(root, "data", "minecraft", registry)
    out = []
    for folder, _, files in os.walk(base):
        for f in files:
            if f.endswith(".json"):
                out.append(os.path.relpath(os.path.join(folder, f), base)[:-5].replace(os.sep, "/"))
    return sorted(out)


# The registries the older client loads from the server, with the entry whose data stands in
# for entries that client does not have.
SYNCED = {
    "worldgen/biome": "forest", "chat_type": "chat", "trim_pattern": "coast", "trim_material": "iron",
    "wolf_variant": "pale", "wolf_sound_variant": "classic", "pig_variant": "temperate",
    "pig_sound_variant": "classic", "frog_variant": "temperate", "cat_variant": "tabby",
    "cat_sound_variant": "classic", "cow_sound_variant": "classic", "cow_variant": "temperate",
    "chicken_sound_variant": "classic", "chicken_variant": "temperate",
    "zombie_nautilus_variant": "temperate", "painting_variant": "kebab",
    "sulfur_cube_archetype": None, "dimension_type": "overworld", "damage_type": "generic",
    "banner_pattern": "base", "enchantment": "unbreaking", "jukebox_song": "13", "instrument": "ponder_goat_horn",
    "test_environment": None, "test_instance": None, "dialog": None, "world_clock": "overworld", "timeline": None,
    "block_transformer": None, "block_state_provider": None, "decorated_pot_pattern": None,
}


def rust_runs(name, table):
    r = runs(table)
    body = ", ".join(f"({a}, {n}, {b})" for a, n, b in r)
    return f"pub static {name}: &[(u32, u32, u32)] = &[{body}];\n"


def rust_bytes(data):
    return "&[" + ", ".join(str(b) for b in data) + "]"


out = ["/* This file is generated by tools/multiversion/gen_tables.py from Mojang's data reports. Do not edit manually. */\n"]
out.append("#![allow(clippy::unreadable_literal, clippy::too_many_lines)]\n")
for state, const in (("handshake", "HANDSHAKE"), ("status", "STATUS"), ("configuration", "CONFIG"), ("play", "PLAY")):
    cb = packet_table(state, "clientbound", new_packets, old_packets)
    sb = packet_table(state, "serverbound", old_packets, new_packets)
    out.append(f"pub static CLIENTBOUND_{const}: &[i16] = &{cb};\n")
    out.append(f"pub static SERVERBOUND_{const}: &[i16] = &{sb};\n")
out.append(rust_runs("BLOCK_STATE", state_table()))
for const, key in (("BLOCK", "minecraft:block"), ("ITEM", "minecraft:item"), ("ENTITY_TYPE", "minecraft:entity_type"),
                   ("PARTICLE", "minecraft:particle_type"), ("SOUND", "minecraft:sound_event"),
                   ("DATA_COMPONENT", "minecraft:data_component_type"), ("CUSTOM_STAT", "minecraft:custom_stat"),
                   ("COMMAND_ARGUMENT", "minecraft:command_argument_type"), ("MAP_DECORATION", "minecraft:map_decoration_type"),
                   ("ATTRIBUTE", "minecraft:attribute"), ("BLOCK_ENTITY_TYPE", "minecraft:block_entity_type"),
                   ("MOB_EFFECT", "minecraft:mob_effect"), ("POTION", "minecraft:potion"), ("MENU", "minecraft:menu")):
    out.append(rust_runs(const, forward(key)))
for const, key in (("ITEM_REVERSE", "minecraft:item"), ("DATA_COMPONENT_REVERSE", "minecraft:data_component_type"),
                   ("BLOCK_REVERSE", "minecraft:block"), ("ENTITY_TYPE_REVERSE", "minecraft:entity_type"),
                   ("MOB_EFFECT_REVERSE", "minecraft:mob_effect")):
    out.append(rust_runs(const, reverse(key)))
out.append("/// Registries that have tags and other ids in the client, with the ids of the entries both have.\n")
out.append("#[expect(clippy::type_complexity, reason = \"generated table\")]\npub static TAG_IDS: &[(&str, &[(u32, u32, u32)])] = &[\n")
for key in sorted(set(new_reg) & set(old_reg)):
    new, old = ids(new_reg, key), ids(old_reg, key)
    if new != old and os.path.isdir(os.path.join(new_dir, "data", "minecraft", "tags", key.removeprefix("minecraft:"))):
        table = [old.get(name) for name in sorted(new, key=new.get)]
        out.append(f"    ({json.dumps(key)}, &[{', '.join(f'({a}, {n}, {b})' for a, n, b in runs(table))}]),\n")
out.append("];\n")
# Static registries that are equal in both versions need no table. Fail when that stops being true.
for key in ("minecraft:villager_profession", "minecraft:villager_type",
            "minecraft:consume_effect_type", "minecraft:recipe_display", "minecraft:slot_display",
            "minecraft:recipe_book_category", "minecraft:number_format_type", "minecraft:position_source_type",
            "minecraft:stat_type", "minecraft:data_component_predicate_type",
            "minecraft:dialog_type", "minecraft:dialog_body_type", "minecraft:input_control_type", "minecraft:dialog_action_type"):
    if ids(new_reg, key) != ids(old_reg, key):
        sys.exit(f"{key} differs between the versions and has no table")
out.append("/// The built-in registries of the client. It takes tags for these and for `REGISTRIES`.\n")
out.append("pub static STATIC_REGISTRIES: &[&str] = &[" + ", ".join(json.dumps(k) for k in sorted(old_reg)) + "];\n")
out.append("/// The versions of the `minecraft:core` data pack that clients with this protocol can have.\n")
out.append(f"pub static VERSION_NAMES: &[&str] = &{json.dumps(old_name.split(','))};\n")
swing = old_packets["play"]["serverbound"].get("minecraft:swing", {}).get("protocol_id")
out.append("/// Whether the client reads the packet layouts that 26.3 brought.\n")
out.append(f"pub const LAYOUT_26_3: bool = {'true' if swing is None else 'false'};\n")
out.append("/// The client's id of the serverbound `swing`, which 26.3 replaced with `punch`.\n")
out.append(f"pub const SWING: Option<i32> = {'None' if swing is None else f'Some({swing})'};\n")
silent = ids(old_reg, "minecraft:sound_event")["minecraft:intentionally_empty"]
out.append(f"/// The client's sound without any audio. 26.4 sends no sound instead.\npub const SILENT_SOUND: i32 = {silent};\n")
old_particles = ids(old_reg, "minecraft:particle_type")
out.append("/// The client's particle for particles that have no stand-in.\n")
out.append(f"pub const PARTICLE_FALLBACK: i32 = {old_particles['minecraft:poof']};\n")
# Before 26.2 a bed was drawn through a block entity that the server sent with the chunk.
bed = -1 if "minecraft:bed" in ids(new_reg, "minecraft:block_entity_type") else ids(old_reg, "minecraft:block_entity_type").get("minecraft:bed", -1)
beds = sorted(s["id"] for name, b in old_blocks.items() if name.endswith("_bed") for s in b["states"]) if bed >= 0 else []
bed_runs = []
for state in beds:
    if bed_runs and bed_runs[-1][0] + bed_runs[-1][1] == state:
        bed_runs[-1][1] += 1
    else:
        bed_runs.append([state, 1])
out.append("/// The client's block entity type for beds, or -1 when it has none, and its bed block states as runs.\n")
out.append(f"pub const BED_ENTITY: i32 = {bed};\n")
out.append("pub static BED_STATES: &[(u32, u32)] = &[" + ", ".join(f"({a}, {n})" for a, n in bed_runs) + "];\n")
def names(key):
    """Entries only the new version has, with the name of their stand-in or an empty string."""
    new, old = ids(new_reg, key), ids(old_reg, key)
    short = lambda name: name.removeprefix("minecraft:")
    pairs = [(short(name), short(stand_in(name, old) or "")) for name in sorted(new) if name not in old]
    return "&[" + ", ".join(f"({json.dumps(a)}, {json.dumps(b)})" for a, b in pairs) + "]"


out.append("/// Names the client lacks, for text that refers to an item or entity by name, and their stand-ins.\n")
out.append(f"pub static ITEM_NAMES: &[(&str, &str)] = {names('minecraft:item')};\n")
out.append(f"pub static ENTITY_NAMES: &[(&str, &str)] = {names('minecraft:entity_type')};\n")


out.append("/// The client's carpet items by dye colour id. A cushion is shown as one.\n")
carpets = [ids(old_reg, "minecraft:item")[f"minecraft:{c}_carpet"] for c in COLORS]
out.append(f"pub static CARPETS: &[i32] = &{carpets};\n")


def state_bits(blocks):
    return max(s["id"] for b in blocks.values() for s in b["states"]).bit_length()


out.append("/// Bits per block state in a chunk section without a palette: the server's and the client's.\n")
out.append(f"pub const STATE_BITS: (u32, u32) = ({state_bits(new_blocks)}, {state_bits(old_blocks)});\n")
out.append("/// Registry, the entries the client has in its own data, and network NBT for the others.\n")
out.append("pub static REGISTRIES: &[(&str, &[&str], &[u8])] = &[\n")
for registry, fallback in SYNCED.items():
    entries = registry_entries(old_dir, registry)
    # A registry with vanilla entries on the server and none on the client is new to the client.
    if not entries and registry_entries(new_dir, registry):
        continue
    data = b""
    if fallback is not None:
        with open(os.path.join(old_dir, "data", "minecraft", registry, fallback + ".json")) as f:
            kind, payload = nbt_payload(json.load(f))
        data = bytes([kind]) + payload
    names = ", ".join(json.dumps(e) for e in entries)
    out.append(f"    ({json.dumps('minecraft:' + registry)}, &[{names}], {rust_bytes(data)}),\n")
out.append("];\n")
with open(out_path, "w") as f:
    f.writelines(out)
