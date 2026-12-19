//! Battle log checks for `oracle/verify.sh`.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;

use super::{
    field, fmt_gains, fmt_str_list, frame_of, is_battle_mode, mark_frame, ok, parse_i64, row_at,
};
use crate::checks::{Row, by_frame, load};

/// Run the battle `battle-findings` checks against CSV logs in `out_dir`.
pub fn check_battle_findings(out_dir: &Path, out: &mut impl Write) -> Result<(), String> {
    // First battle ground truth.
    let rows = load(&out_dir.join("verify_battle.csv"))?;
    let byf = by_frame(&rows)?;
    let mut inb: Vec<&Row> = Vec::new();
    for r in &rows {
        if is_battle_mode(field(r, "game_mode")?) {
            inb.push(r);
        }
    }
    if inb.is_empty() {
        return Err("tape 07 never entered a battle".to_owned());
    }
    let bf = frame_of(inb[0])?;
    let bl = frame_of(inb[inb.len() - 1])?;
    if bf != 24794 {
        return Err(format!("battle starts at f{bf}, expected f24794"));
    }
    ok(
        out,
        &format!("battle f{bf}-{bl} on map $15 (Academy Basement)"),
    )?;

    let mid = row_at(&byf, (bf + 240).min(bl))?;
    if field(mid, "e1_id")? != "10"
        || field(mid, "e1_hp")? != "25"
        || field(mid, "e1_atk")? != "16"
        || field(mid, "e1_dfs")? != "2"
        || field(mid, "e1_agi_bat")? != "6"
        || field(mid, "e1_str_bat")? != "18"
        || field(mid, "e1_dex_bat")? != "8"
    {
        return Err(format!(
            "enemy 1 stats are not the ZoranBult record: id={} hp={} atk={} dfs={} agi={} str={} dex={}",
            field(mid, "e1_id")?,
            field(mid, "e1_hp")?,
            field(mid, "e1_atk")?,
            field(mid, "e1_dfs")?,
            field(mid, "e1_agi_bat")?,
            field(mid, "e1_str_bat")?,
            field(mid, "e1_dex_bat")?,
        ));
    }
    ok(
        out,
        "enemy RAM matches battle/enemies.json id 10 (ZoranBult): hp 25, atk 16, def 2, agi 6, str 18, dex 8",
    )?;

    let mut seen: Vec<String> = Vec::new();
    for f in bf..=bl {
        if let Some(r) = byf.get(&f) {
            let v = field(r, "battle_exp_total")?;
            if seen.last().map(String::as_str) != Some(v) {
                seen.push(v.to_owned());
            }
        }
    }
    if !seen.iter().any(|s| s == "12") || !seen.iter().any(|s| s == "24") {
        let shown: Vec<String> = seen.into_iter().take(8).collect();
        return Err(format!(
            "battle_exp_total never reached 12 then 24; saw {}",
            fmt_str_list(&shown)
        ));
    }
    let last = rows
        .last()
        .ok_or_else(|| "verify_battle.csv is empty".to_owned())?;
    let start_row = row_at(&byf, bf)?;
    let gains = [
        (
            "chaz",
            parse_i64(last, "chaz_exp")? - parse_i64(start_row, "chaz_exp")?,
        ),
        (
            "alys",
            parse_i64(last, "alys_exp")? - parse_i64(start_row, "alys_exp")?,
        ),
        (
            "hahn",
            parse_i64(last, "hahn_exp")? - parse_i64(start_row, "hahn_exp")?,
        ),
    ];
    if gains.iter().any(|&(_, g)| g != 8) {
        return Err(format!(
            "exp gains were {}, expected 8 each (24 total / 3 living)",
            fmt_gains(&gains)
        ));
    }
    let money = parse_i64(last, "current_money")? - parse_i64(start_row, "current_money")?;
    if money != 6 {
        return Err(format!(
            "meseta gain was {money}, expected 6 (2 x ZoranBult meseta_reward 3)"
        ));
    }
    ok(
        out,
        "rewards: battle_exp_total 24 (2 x 12), 8 exp each to 3 living members, +6 meseta (2 x 3) - all matching enemies.json",
    )?;

    // Second battle: Xanafalgue + ZoranBult and critical hit.
    let rows = load(&out_dir.join("verify_battle2.csv"))?;
    let byf = by_frame(&rows)?;
    let mut inb: Vec<&Row> = Vec::new();
    for r in &rows {
        if is_battle_mode(field(r, "game_mode")?) {
            inb.push(r);
        }
    }
    if inb.is_empty() {
        return Err("tape 09 never entered a battle".to_owned());
    }
    let b2f = frame_of(inb[0])?;
    let b2l = frame_of(inb[inb.len() - 1])?;
    let mid = row_at(&byf, (b2f + 240).min(b2l))?;
    if field(mid, "e1_id")? != "9" || field(mid, "e2_id")? != "10" {
        return Err(format!(
            "battle 2 formation is e1={} e2={}, expected 9 (Xanafalgue) and 10 (ZoranBult)",
            field(mid, "e1_id")?,
            field(mid, "e2_id")?
        ));
    }
    let mut totals: Vec<String> = Vec::new();
    for f in b2f..=b2l {
        if let Some(r) = byf.get(&f) {
            let v = field(r, "battle_exp_total")?;
            if totals.last().map(String::as_str) != Some(v) {
                totals.push(v.to_owned());
            }
        }
    }
    if !totals.iter().any(|s| s == "9") || !totals.iter().any(|s| s == "21") {
        let shown: Vec<String> = totals.into_iter().take(8).collect();
        return Err(format!(
            "battle 2 exp total never stepped 9 then 21; saw {}",
            fmt_str_list(&shown)
        ));
    }
    let last = rows
        .last()
        .ok_or_else(|| "verify_battle2.csv is empty".to_owned())?;
    let start_row = row_at(&byf, b2f)?;
    let g2 = [
        (
            "chaz",
            parse_i64(last, "chaz_exp")? - parse_i64(start_row, "chaz_exp")?,
        ),
        (
            "alys",
            parse_i64(last, "alys_exp")? - parse_i64(start_row, "alys_exp")?,
        ),
        (
            "hahn",
            parse_i64(last, "hahn_exp")? - parse_i64(start_row, "hahn_exp")?,
        ),
    ];
    if g2.iter().any(|&(_, g)| g != 7) {
        return Err(format!(
            "battle 2 exp gains were {}, expected 7 each (21 / 3)",
            fmt_gains(&g2)
        ));
    }
    let m2 = parse_i64(last, "current_money")? - parse_i64(start_row, "current_money")?;
    if m2 != 5 {
        return Err(format!("battle 2 meseta gain was {m2}, expected 5 (2 + 3)"));
    }
    let mut crit = None;
    'crit_search: for r in &rows {
        let f = frame_of(r)?;
        if f >= b2f && f <= b2l {
            for i in 0..9 {
                if field(r, &format!("hit_{i:02}"))? == "01" {
                    crit = Some(f);
                    break 'crit_search;
                }
            }
        }
    }
    let Some(crit_frame) = crit else {
        return Err("battle 2 recorded no critical hit (Fighters_Hit_Flags $01)".to_owned());
    };
    ok(
        out,
        &format!(
            "battle 2 f{b2f}-{b2l}: Xanafalgue+ZoranBult, exp 21/3 = 7 each, +5 meseta, critical hit at f{crit_frame}"
        ),
    )?;

    // Level up and equipment stat-lag bug.
    let rows = load(&out_dir.join("verify_levelup.csv"))?;
    let byf = by_frame(&rows)?;
    let mut lvl = None;
    for pair in rows.windows(2) {
        if field(&pair[0], "chaz_level")? == "1" && field(&pair[1], "chaz_level")? == "2" {
            lvl = Some(frame_of(&pair[1])?);
            break;
        }
    }
    let Some(lvl) = lvl else {
        return Err("tape 10 never levelled Chaz to 2".to_owned());
    };
    let last_frame = frame_of(rows.last().expect("non-empty"))?;
    let before = row_at(&byf, lvl - 1)?;
    let after = row_at(&byf, (lvl + 600).min(last_frame))?;
    for (k, b0, a0) in [
        ("chaz_maxhp", "25", "31"),
        ("chaz_maxtp", "10", "13"),
        ("chaz_str", "8", "9"),
        ("chaz_agi", "7", "8"),
        ("chaz_dex", "5", "6"),
    ] {
        let bv = field(before, k)?;
        let av = field(after, k)?;
        if bv != b0 || av != a0 {
            return Err(format!("{k} went {bv}->{av}, expected {b0}->{a0}"));
        }
    }
    ok(
        out,
        &format!(
            "level up at f{lvl}: maxhp 25->31, maxtp 10->13, str 8->9, agi 7->8, dex 5->6, all matching progression.json level 2"
        ),
    )?;
    let mut lag = Vec::new();
    for k in [
        "chaz_atk",
        "chaz_dfs",
        "chaz_str_mod",
        "chaz_agi_mod",
        "chaz_dex_mod",
        "chaz_mdef",
    ] {
        let bv = field(before, k)?;
        let av = field(after, k)?;
        if bv != av {
            lag.push(format!("'{k}': ('{bv}', '{av}')"));
        }
    }
    if !lag.is_empty() {
        return Err(format!(
            "equipment-derived stats refreshed on level up: {{{}}} - the retail stat-lag bug did not reproduce",
            lag.join(", ")
        ));
    }
    ok(
        out,
        "stat lag confirmed: atk_pow stays 18 and the *_mod / magic_dfs stats do not refresh when the base stats rise",
    )?;

    let mut misses = 0_usize;
    for pair in rows.windows(2) {
        if !is_battle_mode(field(&pair[0], "game_mode")?) {
            continue;
        }
        let mut all_ff = true;
        let mut any_not_ff = false;
        for i in 0..9 {
            let key = format!("hit_{i:02}");
            if field(&pair[1], &key)? != "FF" {
                all_ff = false;
            }
            if field(&pair[0], &key)? != "FF" {
                any_not_ff = true;
            }
        }
        if all_ff && any_not_ff {
            misses += 1;
        }
    }
    if misses == 0 {
        return Err("tape 10 recorded no all-FF hit-flag frame (no miss sample)".to_owned());
    }
    ok(
        out,
        &format!("miss samples present in tape 10 ({misses} all-FF resolutions)"),
    )?;

    // Escape leaves battle mode.
    let rows = load(&out_dir.join("verify_escape.csv"))?;
    let cf = mark_frame(&rows, "confirm_run")?;
    let mut left_frame = None;
    for r in &rows {
        if frame_of(r)? > cf && !is_battle_mode(field(r, "game_mode")?) {
            left_frame = Some(field(r, "frame")?);
            break;
        }
    }
    let Some(left_frame) = left_frame else {
        return Err("tape 12 never left battle mode after confirming RUN".to_owned());
    };
    ok(
        out,
        &format!("escape confirmed at f{cf} leaves battle at f{left_frame}"),
    )?;

    // DEFEND and physical_prop clobber.
    let rows = load(&out_dir.join("verify_defend.csv"))?;
    let byf = by_frame(&rows)?;
    let cd = mark_frame(&rows, "confirm_defend")?;
    let cmd = field(row_at(&byf, cd + 150)?, "cmd0_index")?;
    if cmd != "5" {
        return Err(format!("defend selection wrote command {cmd}, expected 5"));
    }
    let mut props: BTreeSet<String> = BTreeSet::new();
    for r in &rows {
        let f = frame_of(r)?;
        if f >= cd && f <= cd + 3000 {
            props.insert(field(r, "alys_phys_prop")?.to_owned());
        }
    }
    if !props.contains("258") || !props.contains("514") {
        let shown: Vec<String> = props.into_iter().collect();
        return Err(format!(
            "alys physical_prop never toggled 514<->258 while defending; saw {}",
            fmt_str_list(&shown)
        ));
    }
    let mut saves: BTreeSet<String> = BTreeSet::new();
    for r in &rows {
        saves.insert(field(r, "alys_phys_prop_save")?.to_owned());
    }
    if saves.len() != 1 || !saves.contains("0") {
        let shown: Vec<String> = saves.into_iter().collect();
        return Err(format!(
            "physical_prop_save was written ({}); retail leaves it 0",
            fmt_str_list(&shown)
        ));
    }
    let mut others: BTreeSet<String> = BTreeSet::new();
    for r in &rows {
        let f = frame_of(r)?;
        if f >= cd && f <= cd + 3000 {
            others.insert(field(r, "chaz_phys_prop")?.to_owned());
        }
    }
    if others.len() != 1 || !others.contains("514") {
        let shown: Vec<String> = others.into_iter().collect();
        return Err(format!(
            "a non-defending member's physical_prop changed: {}",
            fmt_str_list(&shown)
        ));
    }
    ok(
        out,
        "defend: command 5 selected; physical_prop 514->258 on the defender only, physical_prop_save stays 0 (the retail clobber)",
    )
}
