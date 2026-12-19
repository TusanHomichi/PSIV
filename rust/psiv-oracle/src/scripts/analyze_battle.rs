//! Pull battle ground truth out of an oracle CSV log.
//!
//! Ported from the retired Python `analyze_battle` script.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use serde_json::Value;

use crate::checks::{Row, load};
use crate::host_binary::repo_root;
use crate::paths::join_rel;

const ENEMY_SLOTS: &[u8] = &[1, 2, 3, 4];
const CHAR_SLOTS: &[&str] = &["chaz", "alys", "hahn"];

const USAGE: &str = "\
usage:
  psiv-oracle analyze-battle <log.csv> [--actions]";

fn battle_routine_name(val: Option<i64>) -> &'static str {
    match val {
        Some(0x00) => "Nothing",
        Some(0x02) => "wait",
        Some(0x04) => "init",
        Some(0x06) => "loc_5380",
        Some(0x08) => "ProcessCOMD",
        Some(0x0A) => "ProcessMACRO",
        Some(0x0C) => "ProcessRUN",
        Some(0x0E) => "OrderTurns",
        Some(0x10) => "loc_576A",
        Some(0x12) => "loc_6672",
        Some(0x14) => "loc_6670",
        Some(0x16) => "DoAttackEffect",
        Some(0x18) => "loc_67AE",
        Some(0x1A) => "loc_67BE",
        Some(0x1C) => "loc_5366",
        Some(0x1E) => "loc_66B8",
        Some(0x20) => "loc_684A",
        Some(0x22) => "loc_68C0",
        _ => "?",
    }
}

fn fighter_label(idx: i64) -> String {
    match idx {
        1 => "Alys".to_owned(),
        2 => "Chaz".to_owned(),
        3 => "Hahn".to_owned(),
        6 => "Enemy1".to_owned(),
        7 => "Enemy2".to_owned(),
        8 => "Enemy3".to_owned(),
        9 => "Enemy4".to_owned(),
        other => format!("#{other}"),
    }
}

fn cmd_label(cmd: Option<i64>) -> String {
    match cmd {
        Some(0) => "-".to_owned(),
        Some(1) => "attack".to_owned(),
        Some(2) => "technique".to_owned(),
        Some(3) => "skill".to_owned(),
        Some(4) => "item".to_owned(),
        Some(5) => "defend".to_owned(),
        Some(other) => other.to_string(),
        None => "None".to_owned(),
    }
}

fn s16(v: i64) -> i64 {
    if v > 32767 { v - 65536 } else { v }
}

/// Load the set of column names formatted as hex from `oracle/ram_map.json`.
pub fn load_hex_fields(root: &Path) -> Result<HashSet<String>, String> {
    let path = join_rel(root, "oracle/ram_map.json");
    let text =
        fs::read_to_string(&path).map_err(|err| format!("reading {}: {err}", path.display()))?;
    let doc: Value =
        serde_json::from_str(&text).map_err(|err| format!("parsing {}: {err}", path.display()))?;
    let mut set = HashSet::new();
    if let Some(fields) = doc.get("fields").and_then(Value::as_array) {
        for field in fields {
            if field.get("hex").and_then(Value::as_bool) == Some(true)
                && let Some(name) = field.get("name").and_then(Value::as_str)
            {
                set.insert(name.to_owned());
            }
        }
    }
    Ok(set)
}

fn num(row: &Row, key: &str, hex_fields: &HashSet<String>) -> Option<i64> {
    let raw = row.get(key)?.trim();
    if raw.is_empty() {
        return None;
    }
    if hex_fields.contains(key) {
        i64::from_str_radix(raw, 16).ok()
    } else {
        raw.parse::<i64>().ok()
    }
}

fn get_str<'a>(row: &'a Row, key: &str) -> &'a str {
    row.get(key).map_or("", String::as_str)
}

fn fmt_opt(v: Option<i64>) -> String {
    v.map_or_else(|| "None".to_owned(), |n| n.to_string())
}

fn frame_of(row: &Row) -> i64 {
    row.get("frame")
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(0)
}

fn run_summary(log: &Path, hex_fields: &HashSet<String>) -> Result<(), String> {
    let rows = load(log)?;
    if rows.is_empty() {
        return Err("empty log".to_owned());
    }
    let in_battle: Vec<&Row> = rows
        .iter()
        .filter(|r| matches!(get_str(r, "game_mode"), "0010" | "0014"))
        .collect();
    if in_battle.is_empty() {
        println!("no battle in this log (game_mode never reached $10/$14)");
        return Ok(());
    }
    let first = frame_of(in_battle[0]);
    let last = frame_of(in_battle[in_battle.len() - 1]);
    println!("battle frames {first}-{last} ({} frames)", last - first + 1);

    let byf: HashMap<i64, &Row> = rows.iter().map(|r| (frame_of(r), r)).collect();
    let at_start = byf[&first];
    println!(
        "  entered from map {} priority={} enemy_count={}",
        get_str(at_start, "map_index"),
        get_str(at_start, "battle_priority"),
        get_str(at_start, "enemy_count"),
    );

    let settle = byf
        .get(&(first + 240).min(last))
        .copied()
        .unwrap_or(at_start);
    println!("\nenemies at battle start:");
    for &e in ENEMY_SLOTS {
        let eid = num(settle, &format!("e{e}_id"), hex_fields);
        let hp = num(settle, &format!("e{e}_hp"), hex_fields);
        if hp.unwrap_or(0) == 0 {
            continue;
        }
        println!(
            "  enemy {e}: id={} hp={}/{} lvl={} agi={}/{} str={} dex={} atk={} dfs={}",
            fmt_opt(eid),
            fmt_opt(hp),
            fmt_opt(num(settle, &format!("e{e}_maxhp"), hex_fields)),
            fmt_opt(num(settle, &format!("e{e}_level"), hex_fields)),
            fmt_opt(num(settle, &format!("e{e}_agi"), hex_fields)),
            fmt_opt(num(settle, &format!("e{e}_agi_bat"), hex_fields)),
            fmt_opt(num(settle, &format!("e{e}_str"), hex_fields)),
            fmt_opt(num(settle, &format!("e{e}_dex"), hex_fields)),
            fmt_opt(num(settle, &format!("e{e}_atk"), hex_fields)),
            fmt_opt(num(settle, &format!("e{e}_dfs"), hex_fields)),
        );
    }
    println!("party at battle start:");
    for &c in CHAR_SLOTS {
        let hp_key = format!("{c}_hp");
        if !settle.contains_key(&hp_key) {
            continue;
        }
        println!(
            "  {c}: hp={}/{} tp={}/{} lvl={} exp={} agi={}/{} str={} dex={} atk={} dfs={}",
            fmt_opt(num(settle, &hp_key, hex_fields)),
            fmt_opt(num(settle, &format!("{c}_maxhp"), hex_fields)),
            fmt_opt(num(settle, &format!("{c}_tp"), hex_fields)),
            fmt_opt(num(settle, &format!("{c}_maxtp"), hex_fields)),
            fmt_opt(num(settle, &format!("{c}_level"), hex_fields)),
            fmt_opt(num(settle, &format!("{c}_exp"), hex_fields)),
            fmt_opt(num(settle, &format!("{c}_agi"), hex_fields)),
            fmt_opt(num(settle, &format!("{c}_agi_bat"), hex_fields)),
            fmt_opt(num(settle, &format!("{c}_str"), hex_fields)),
            fmt_opt(num(settle, &format!("{c}_dex"), hex_fields)),
            fmt_opt(num(settle, &format!("{c}_atk"), hex_fields)),
            fmt_opt(num(settle, &format!("{c}_dfs"), hex_fields)),
        );
    }

    println!("\nbattle routine timeline:");
    let mut prev: Option<(&str, &str)> = None;
    for r in &rows {
        let f = frame_of(r);
        if f < first || f > last {
            continue;
        }
        let br_s = get_str(r, "battle_routine");
        let br2_s = get_str(r, "battle_routine_2");
        let key = (br_s, br2_s);
        if prev != Some(key) {
            let br = num(r, "battle_routine", hex_fields);
            println!(
                "  f{f:<7} Battle_Routine={br_s} ({}) Routine_2={br2_s} comd={}",
                battle_routine_name(br),
                get_str(r, "battle_total_comd"),
            );
            prev = Some(key);
        }
    }

    let order_row = rows.iter().find(|r| {
        let f = frame_of(r);
        first <= f
            && f <= last
            && (0..12).any(|i| {
                let key = format!("turn_{i:02}");
                r.get(&key).map_or("0000", String::as_str) != "0000"
            })
    });
    if let Some(r) = order_row {
        let f = frame_of(r);
        println!("\nBattle_Turn_Order first populated at f{f}:");
        let words: Vec<&str> = (0..12)
            .map(|i| get_str(r, &format!("turn_{i:02}")))
            .collect();
        println!("  raw words: {}", words.join(" "));
        println!(
            "  (entries are 4 bytes: fighter index word, then agility one byte in; see Battle_OrderTurns, ps4.asm)"
        );
    }

    println!("\nHP changes (damage/heal events):");
    let mut tracked: Vec<(String, String)> = ENEMY_SLOTS
        .iter()
        .map(|&e| (format!("e{e}_hp"), format!("enemy{e}")))
        .collect();
    for &c in CHAR_SLOTS {
        tracked.push((format!("{c}_hp"), c.to_owned()));
    }
    let mut prev_vals: HashMap<&str, Option<i64>> = tracked
        .iter()
        .filter(|(k, _)| at_start.contains_key(k))
        .map(|(k, _)| (k.as_str(), num(at_start, k, hex_fields)))
        .collect();
    for f in first..=last {
        let Some(&r) = byf.get(&f) else {
            continue;
        };
        for (key, label) in &tracked {
            if !r.contains_key(key) {
                continue;
            }
            let v = num(r, key, hex_fields);
            let p = prev_vals.get(key.as_str()).copied().flatten();
            if let (Some(pv), Some(vv)) = (p, v)
                && vv != pv
            {
                let delta = vv - pv;
                let hits: Vec<&str> = (0..10)
                    .map(|i| get_str(r, &format!("hit_{i:02}")))
                    .collect();
                let dmgs: Vec<&str> = (0..9).map(|i| get_str(r, &format!("dmg_{i:02}"))).collect();
                println!(
                    "  f{f:<7} {label:<7} hp {pv:5} -> {vv:5} ({delta:+})  rng={}",
                    get_str(r, "rng_seed")
                );
                println!("           hit_flags: {}", hits.join(" "));
                println!("           dmg_list:  {}", dmgs.join(" "));
            }
            prev_vals.insert(key.as_str(), v);
        }
    }

    println!("\nrewards:");
    for &c in CHAR_SLOTS {
        let k = format!("{c}_exp");
        if !rows[0].contains_key(&k) {
            continue;
        }
        if let (Some(before), Some(after)) = (
            num(at_start, &k, hex_fields),
            num(&rows[rows.len() - 1], &k, hex_fields),
        ) && after != before
        {
            println!("  {c} exp {before} -> {after} (+{})", after - before);
        }
    }
    if rows[0].contains_key("current_money")
        && let (Some(b), Some(aft)) = (
            num(at_start, "current_money", hex_fields),
            num(&rows[rows.len() - 1], "current_money", hex_fields),
        )
    {
        println!("  meseta {b} -> {aft} (+{})", aft - b);
    }
    if rows[0].contains_key("battle_meseta_total") {
        let vals: BTreeSet<i64> = (first..=last)
            .filter_map(|f| {
                byf.get(&f)
                    .and_then(|r| num(r, "battle_meseta_total", hex_fields))
            })
            .filter(|&v| v != 0)
            .collect();
        let rendered: Vec<i64> = vals.into_iter().collect();
        println!("  battle_meseta_total values seen: {rendered:?}");
    }
    Ok(())
}

fn run_actions(log: &Path, hex_fields: &HashSet<String>) -> Result<(), String> {
    let rows = load(log)?;
    if rows.is_empty() {
        return Err("empty log".to_owned());
    }
    let byf: HashMap<i64, &Row> = rows.iter().map(|r| (frame_of(r), r)).collect();
    let candidates = [
        ("e1_hp", "Enemy1"),
        ("e2_hp", "Enemy2"),
        ("e3_hp", "Enemy3"),
        ("e4_hp", "Enemy4"),
        ("chaz_hp", "Chaz"),
        ("alys_hp", "Alys"),
        ("hahn_hp", "Hahn"),
    ];
    let hpk: Vec<(&str, &str)> = candidates
        .into_iter()
        .filter(|(k, _)| rows[0].contains_key(*k))
        .collect();

    let mut wins: Vec<(i64, i64)> = Vec::new();
    let mut cur: Option<i64> = None;
    for r in &rows {
        let in_b = matches!(get_str(r, "game_mode"), "0010" | "0014");
        let f = frame_of(r);
        if in_b && cur.is_none() {
            cur = Some(f);
        } else if !in_b && let Some(start) = cur.take() {
            wins.push((start, f - 1));
        }
    }
    if let Some(start) = cur {
        wins.push((start, frame_of(&rows[rows.len() - 1])));
    }

    let last_frame = frame_of(&rows[rows.len() - 1]);
    for (bi, (bf, bl)) in wins.into_iter().enumerate() {
        println!("\n=== battle {}: f{bf}-{bl} ===", bi + 1);
        let m = byf.get(&(bf + 400).min(bl)).copied().unwrap_or(byf[&bf]);
        let mut es = Vec::new();
        for &e in ENEMY_SLOTS {
            if num(m, &format!("e{e}_hp"), hex_fields).unwrap_or(0) != 0 {
                es.push(format!(
                    "{e}:id{}",
                    fmt_opt(num(m, &format!("e{e}_id"), hex_fields))
                ));
            }
        }
        println!(
            "  formation {}  run_chance={}  ambush={}",
            es.join(" "),
            get_str(m, "enemy_run_chance"),
            get_str(m, "enemy_ambush_chance"),
        );

        let mut prev_actor: Option<i64> = None;
        let mut act_start: i64 = bf;
        let mut hp_at: HashMap<&str, i64> = hpk
            .iter()
            .filter_map(|&(k, _)| num(byf[&bf], k, hex_fields).map(|v| (k, s16(v))))
            .collect();

        let close_action = |actor: i64, start: i64, r: &Row, hp_at: &HashMap<&str, i64>| {
            let hp_now: HashMap<&str, i64> = hpk
                .iter()
                .filter_map(|&(k, _)| num(r, k, hex_fields).map(|v| (k, s16(v))))
                .collect();
            let mut moved = Vec::new();
            for &(k, name) in &hpk {
                if let (Some(&a0), Some(&b0)) = (hp_at.get(k), hp_now.get(k))
                    && a0 != b0
                {
                    moved.push(format!("{name} {a0}->{b0} ({:+})", b0 - a0));
                }
            }
            let rr = byf.get(&start).copied().unwrap_or(r);
            let ci = actor - 1;
            let cmd = if (0..5).contains(&ci) {
                let ck = format!("cmd{ci}_index");
                if rr.contains_key(&ck) {
                    num(rr, &ck, hex_fields)
                } else {
                    None
                }
            } else {
                None
            };
            let flags: Vec<&str> = (0..9)
                .map(|i| get_str(rr, &format!("hit_{i:02}")))
                .collect();
            let eff = if moved.is_empty() {
                "NO HP CHANGE (miss, defend, or non-damaging)".to_owned()
            } else {
                moved.join(", ")
            };
            println!(
                "  f{start:<7} {:<7} cmd={}  {eff}",
                fighter_label(actor),
                cmd_label(cmd),
            );
            println!(
                "           hit_flags {}  rng={}",
                flags.join(" "),
                get_str(rr, "rng_seed")
            );
            hp_now
        };

        let mut last_row: Option<&Row> = None;
        for f in bf..=bl {
            let Some(&r) = byf.get(&f) else {
                continue;
            };
            last_row = Some(r);
            let mut a = if r.contains_key("battle_actor") {
                num(r, "battle_actor", hex_fields).unwrap_or(0)
            } else {
                0
            };
            if !(1..=9).contains(&a) {
                a = prev_actor.unwrap_or(0);
            }
            let a_opt = (a != 0).then_some(a);
            if a_opt != prev_actor {
                if let Some(actor) = prev_actor {
                    hp_at = close_action(actor, act_start, r, &hp_at);
                }
                prev_actor = a_opt;
                act_start = f;
            }
        }
        if let (Some(actor), Some(lr)) = (prev_actor, last_row) {
            let _ = close_action(actor, act_start, lr, &hp_at);
        }

        let end = byf
            .get(&(bl + 300).min(last_frame))
            .copied()
            .unwrap_or(&rows[rows.len() - 1]);
        let mut parts = Vec::new();
        for &c in CHAR_SLOTS {
            let k = format!("{c}_exp");
            if rows[0].contains_key(&k)
                && let (Some(e1), Some(e0)) =
                    (num(end, &k, hex_fields), num(byf[&bf], &k, hex_fields))
            {
                parts.push(format!("{c} exp +{}", e1 - e0));
            }
        }
        let exp_total = if rows[0].contains_key("battle_exp_total") {
            format!(
                ", exp_total={}",
                fmt_opt(num(end, "battle_exp_total", hex_fields))
            )
        } else {
            String::new()
        };
        println!("  rewards: {}{exp_total}", parts.join(", "));
    }
    Ok(())
}

/// CLI handler for `psiv-oracle analyze-battle`.
pub fn run_cli(args: &[String]) -> ExitCode {
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help") {
        println!("{USAGE}");
        return if args.is_empty() {
            ExitCode::from(2)
        } else {
            ExitCode::SUCCESS
        };
    }
    let mut log: Option<&str> = None;
    let mut actions = false;
    for arg in args {
        match arg.as_str() {
            "--actions" => actions = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            other if !other.starts_with('-') && log.is_none() => log = Some(other),
            other => {
                eprintln!("psiv-oracle analyze-battle: unknown argument: {other}\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(log) = log else {
        eprintln!("psiv-oracle analyze-battle: missing log path\n{USAGE}");
        return ExitCode::from(2);
    };
    let root = repo_root();
    let res = load_hex_fields(&root).and_then(|hex| {
        if actions {
            run_actions(Path::new(log), &hex)
        } else {
            run_summary(Path::new(log), &hex)
        }
    });
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("psiv-oracle analyze-battle: {err}");
            ExitCode::FAILURE
        }
    }
}
