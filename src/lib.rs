use horizon_mod_sdk::server::{
    Args, BlockPos, Player, Registration, ServerMod, players, server_commands, world,
};
use horizon_mod_sdk::storage;
use std::collections::{HashSet, VecDeque};

/// Extra logs one break can bring down. One command each; a hook may queue 64.
const MAX_LOGS: usize = 63;
/// Extra ore blocks. Two commands each (drops with the tool's enchantments, then remove).
const MAX_ORE: usize = 31;
/// Neighbour blocks looked at before giving up, so one break never searches for long.
const SEARCH: usize = 600;
/// Operator level the commands run at.
const OP: u8 = 2;

struct VeinMiner;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Log,
    Ore,
}

/// `minecraft:oak_log[axis=y]` -> `minecraft:oak_log`.
fn block_id(state: &str) -> &str {
    state.split('[').next().unwrap_or(state)
}

/// What kind of block this is and which blocks join it: all oak logs and stripped oak logs
/// are one tree, iron ore and deepslate iron ore are one vein.
fn family(id: &str) -> Option<(Kind, String)> {
    let name = id.strip_prefix("minecraft:").unwrap_or(id);
    for suffix in ["_log", "_wood", "_stem", "_hyphae"] {
        let Some(base) = name.strip_suffix(suffix) else {
            continue;
        };
        let base = base.strip_prefix("stripped_").unwrap_or(base);
        // Only the nether's stems are trees: pumpkin and melon stems are crops.
        if (suffix == "_stem" || suffix == "_hyphae") && base != "crimson" && base != "warped" {
            return None;
        }
        return Some((Kind::Log, base.to_string()));
    }
    if name == "ancient_debris" {
        return Some((Kind::Ore, name.to_string()));
    }
    let base = name.strip_suffix("_ore")?;
    Some((Kind::Ore, base.strip_prefix("deepslate_").unwrap_or(base).to_string()))
}

fn tool(kind: Kind) -> &'static str {
    match kind {
        Kind::Log => "#minecraft:axes",
        Kind::Ore => "#minecraft:pickaxes",
    }
}

fn off_key(player: &Player) -> String {
    format!("off.{}", player.id)
}

fn is_off(player: &Player) -> bool {
    storage::get(&off_key(player)).is_some_and(|v| v.first() == Some(&1))
}

/// The blocks joined to `start` (diagonals count) that are in the same family, nearest first.
fn find(dimension: &str, start: BlockPos, kind: Kind, base: &str, limit: usize) -> Vec<BlockPos> {
    let mut seen: HashSet<(i32, i32, i32)> = HashSet::new();
    let mut queue: VecDeque<(i32, i32, i32)> = VecDeque::new();
    let mut found = Vec::new();
    let mut looked = 0;
    seen.insert((start.x, start.y, start.z));
    queue.push_back((start.x, start.y, start.z));
    while let Some((x, y, z)) = queue.pop_front() {
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let p = (x + dx, y + dy, z + dz);
                    if !seen.insert(p) {
                        continue;
                    }
                    looked += 1;
                    if looked > SEARCH {
                        return found;
                    }
                    let Some(state) = world::get_block(dimension, p.0, p.1, p.2) else {
                        continue;
                    };
                    if family(block_id(&state)) != Some((kind, base.to_string())) {
                        continue;
                    }
                    found.push(BlockPos { x: p.0, y: p.1, z: p.2 });
                    if found.len() >= limit {
                        return found;
                    }
                    queue.push_back(p);
                }
            }
        }
    }
    found
}

/// The commands that break the block at `b`. Both only run while the player still holds the tool.
fn breaking(kind: Kind, b: &BlockPos) -> Vec<String> {
    let held = format!("execute if items entity @s weapon.mainhand {} run", tool(kind));
    match kind {
        Kind::Log => vec![format!("{held} setblock {} {} {} minecraft:air destroy", b.x, b.y, b.z)],
        Kind::Ore => vec![
            format!("{held} loot spawn {} {} {} mine {} {} {} mainhand", b.x, b.y, b.z, b.x, b.y, b.z),
            format!("{held} setblock {} {} {} minecraft:air", b.x, b.y, b.z),
        ],
    }
}

impl ServerMod for VeinMiner {
    fn init() -> Result<(Self, Registration), String> {
        Ok((VeinMiner, Registration::new().command("veinminer").on_blocks()))
    }

    fn command(&mut self, player: &Player, _name: &str, _args: &Args) -> Result<Option<String>, String> {
        let now_off = !is_off(player);
        storage::set(&off_key(player), &[u8::from(now_off)]).map_err(|e| e.to_string())?;
        Ok(Some(if now_off { "Vein Miner: off".into() } else { "Vein Miner: on".into() }))
    }

    fn block_broken(&mut self, player: &Player, pos: BlockPos, state: &str) {
        if is_off(player)
            || player.game_mode == players::GameMode::Creative
            || player.game_mode == players::GameMode::Spectator
        {
            return;
        }
        let Some((kind, base)) = family(block_id(state)) else {
            return;
        };
        let limit = if kind == Kind::Log { MAX_LOGS } else { MAX_ORE };
        for b in find(&player.dimension, pos, kind, &base, limit) {
            for line in breaking(kind, &b) {
                if server_commands::run(&line, Some(player.id.as_str()), OP).is_err() {
                    return;
                }
            }
        }
    }
}

horizon_mod_sdk::export_server_mod!(VeinMiner);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families_join_the_right_blocks() {
        assert_eq!(family("minecraft:oak_log"), Some((Kind::Log, "oak".into())));
        assert_eq!(family("minecraft:stripped_oak_wood"), Some((Kind::Log, "oak".into())));
        assert_eq!(family("minecraft:crimson_stem"), Some((Kind::Log, "crimson".into())));
        assert_eq!(family("minecraft:pumpkin_stem"), None);
        assert_eq!(family("minecraft:deepslate_iron_ore"), family("minecraft:iron_ore"));
        assert_eq!(family("minecraft:ancient_debris"), Some((Kind::Ore, "ancient_debris".into())));
        assert_eq!(family("minecraft:stone"), None);
        assert_eq!(block_id("minecraft:oak_log[axis=y]"), "minecraft:oak_log");
    }

    #[test]
    fn ores_cost_two_commands_logs_one() {
        let b = BlockPos { x: 1, y: 2, z: 3 };
        assert_eq!(breaking(Kind::Log, &b).len(), 1);
        assert_eq!(breaking(Kind::Ore, &b).len(), 2);
    }
}
