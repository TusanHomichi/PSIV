//! Collect same-matchup damage samples from the basement fight.
//!
//! Ported from the retired Python `damage_census` script.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, ExitCode};

use crate::checks::{Row, load};
use crate::host_binary::{
    DEFAULT_CORE_REL, DEFAULT_RAM_MAP_REL, DEFAULT_ROM_NAME, ensure_once, repo_root,
};
use crate::paths::join_rel;

const USAGE: &str = "\
usage:
  psiv-oracle damage-census [--runs N]";

#[derive(Clone, Debug)]
struct Sample {
    shift: usize,
    frame: i64,
    attacker: String,
    defender: String,
    damage: i64,
    crit: bool,
}

fn s16(v: i64) -> i64 {
    if v > 32767 { v - 65536 } else { v }
}

fn party_name(actor: i64) -> String {
    match actor {
        1 => "Alys".to_owned(),
        2 => "Chaz".to_owned(),
        3 => "Hahn".to_owned(),
        6..=9 => format!("enemy{}", actor - 5),
        other => format!("#{other}"),
    }
}

fn split_tape7(root: &Path) -> Result<(String, String), String> {
    let path = join_rel(root, "oracle/tapes/07_first_battle.tape");
    let text =
        fs::read_to_string(&path).map_err(|err| format!("reading {}: {err}", path.display()))?;
    let (head, tail) = text
        .split_once("120 . battle_start")
        .ok_or_else(|| "07_first_battle.tape missing '120 . battle_start'".to_owned())?;
    Ok((head.to_owned(), tail.to_owned()))
}

fn run_one(root: &Path, shift: usize, head: &str, tail: &str) -> Result<Vec<Sample>, String> {
    let tape = join_rel(root, "oracle/tmp_census.tape");
    fs::write(&tape, format!("{head}{} . battle_start{tail}", 120 + shift))
        .map_err(|err| format!("writing {}: {err}", tape.display()))?;
    let out = join_rel(root, "oracle/logs/census.csv");
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("creating {}: {err}", parent.display()))?;
    }
    let host = ensure_once().map_err(|e| e.to_string())?;
    let output = Command::new(host.path())
        .args([
            "--core",
            &join_rel(root, DEFAULT_CORE_REL).to_string_lossy(),
            "--rom",
            &join_rel(root, DEFAULT_ROM_NAME).to_string_lossy(),
            "--map",
            &join_rel(root, DEFAULT_RAM_MAP_REL).to_string_lossy(),
            "--tape",
            &tape.to_string_lossy(),
            "--groups",
            "core,battle,bhit,enemy,chars",
            "--out",
            &out.to_string_lossy(),
        ])
        .output()
        .map_err(|err| format!("running oracle host: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "oracle exited {:?}: {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let rows = load(&out)?;
    let byf: HashMap<i64, &Row> = rows
        .iter()
        .filter_map(|r| Some((r.get("frame")?.trim().parse::<i64>().ok()?, r)))
        .collect();
    let inb: Vec<&Row> = rows
        .iter()
        .filter(|r| {
            matches!(
                r.get("game_mode").map(String::as_str),
                Some("0010" | "0014")
            )
        })
        .collect();
    if inb.is_empty() {
        return Ok(Vec::new());
    }
    let bf = inb[0]["frame"].trim().parse::<i64>().unwrap_or(0);
    let bl = inb[inb.len() - 1]["frame"]
        .trim()
        .parse::<i64>()
        .unwrap_or(0);
    let mid = byf.get(&(bf + 400).min(bl)).copied().unwrap_or(byf[&bf]);

    let mut tracked: Vec<(String, String)> = Vec::new();
    for e in 1..=4 {
        let eid = mid.get(&format!("e{e}_id")).map_or("None", String::as_str);
        tracked.push((format!("e{e}_hp"), format!("id{eid}")));
    }
    for c in ["chaz", "alys", "hahn"] {
        tracked.push((format!("{c}_hp"), c.to_owned()));
    }
    let mut prev: HashMap<&str, i64> = tracked
        .iter()
        .filter_map(|(k, _)| {
            let v = byf[&bf].get(k)?.trim().parse::<i64>().ok()?;
            Some((k.as_str(), s16(v)))
        })
        .collect();

    let mut samples = Vec::new();
    for f in bf..=bl {
        let Some(&r) = byf.get(&f) else {
            continue;
        };
        let actor = r
            .get("battle_actor")
            .filter(|s| !s.trim().is_empty())
            .and_then(|s| i64::from_str_radix(s.trim(), 16).ok())
            .unwrap_or(0);
        for (key, who) in &tracked {
            let Some(v_raw) = r.get(key) else {
                continue;
            };
            let Ok(v_dec) = v_raw.trim().parse::<i64>() else {
                continue;
            };
            let v = s16(v_dec);
            if let Some(&p) = prev.get(key.as_str())
                && v != p
                && (v - p).abs() < 500
                && v < p
            {
                let crit =
                    (0..9).any(|i| r.get(&format!("hit_{i:02}")).map(String::as_str) == Some("01"));
                samples.push(Sample {
                    shift,
                    frame: f,
                    attacker: party_name(actor),
                    defender: who.clone(),
                    damage: p - v,
                    crit,
                });
            }
            prev.insert(key.as_str(), v);
        }
    }
    Ok(samples)
}

/// CLI handler for `psiv-oracle damage-census`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let mut runs = 20usize;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--runs" => {
                if i + 1 >= args.len() {
                    eprintln!("psiv-oracle damage-census: missing value for --runs\n{USAGE}");
                    return ExitCode::from(2);
                }
                i += 1;
                match args[i].parse::<usize>() {
                    Ok(n) => runs = n,
                    Err(_) => {
                        eprintln!("psiv-oracle damage-census: invalid --runs {:?}", args[i]);
                        return ExitCode::from(2);
                    }
                }
            }
            other => {
                eprintln!("psiv-oracle damage-census: unknown argument: {other}\n{USAGE}");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let root = repo_root();
    let res = (|| -> Result<(), String> {
        let (head, tail) = split_tape7(&root)?;
        let mut all_samples = Vec::new();
        for shift in 0..runs {
            let s = run_one(&root, shift, &head, &tail)?;
            println!("  shift {shift:>3}: {} damage events", s.len());
            let _ = std::io::stdout().flush();
            all_samples.extend(s);
        }

        println!("\n{} damage samples over {runs} runs\n", all_samples.len());
        let mut groups: HashMap<(String, String), Vec<&Sample>> = HashMap::new();
        for s in &all_samples {
            groups
                .entry((s.attacker.clone(), s.defender.clone()))
                .or_default()
                .push(s);
        }
        println!(
            "{:<28} {:>4} {:>4} {:>4} {:>6} {:>6}  histogram",
            "matchup", "n", "min", "max", "mean", "crits"
        );
        let mut sorted_groups: Vec<((String, String), Vec<&Sample>)> = groups.into_iter().collect();
        sorted_groups.sort_by_key(|(_, rows)| std::cmp::Reverse(rows.len()));
        for ((atk, dfn), rows) in sorted_groups {
            let dmg: Vec<i64> = rows.iter().map(|r| r.damage).collect();
            let crits = rows.iter().filter(|r| r.crit).count();
            let mut hist: BTreeMap<i64, usize> = BTreeMap::new();
            for &d in &dmg {
                *hist.entry(d).or_insert(0) += 1;
            }
            let h: Vec<String> = hist.into_iter().map(|(k, v)| format!("{k}:{v}")).collect();
            let min_d = dmg.iter().copied().min().unwrap_or(0);
            let max_d = dmg.iter().copied().max().unwrap_or(0);
            let mean = (dmg.iter().sum::<i64>() as f64) / (dmg.len() as f64);
            println!(
                "{:<28} {:>4} {:>4} {:>4} {:>6.2} {:>6}  {}",
                format!("{atk} -> {dfn}"),
                dmg.len(),
                min_d,
                max_d,
                mean,
                crits,
                h.join(" ")
            );
        }

        let out = join_rel(&root, "oracle/logs/damage_census.csv");
        let mut csv_text = "shift,frame,attacker,defender,damage,crit\n".to_owned();
        for s in &all_samples {
            csv_text.push_str(&format!(
                "{},{},{},{},{},{}\n",
                s.shift,
                s.frame,
                s.attacker,
                s.defender,
                s.damage,
                if s.crit { "True" } else { "False" }
            ));
        }
        fs::write(&out, csv_text).map_err(|err| format!("writing {}: {err}", out.display()))?;
        println!("\nwrote {}", out.display());
        Ok(())
    })();
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("psiv-oracle damage-census: {err}");
            ExitCode::FAILURE
        }
    }
}
