//! Read the runner's archived stdout. A chapter's closing party may have
//! healed or changed since the fight, so keep each battle's own end line.

use std::{fs, path::Path};

use crate::read_json;

fn decimal(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn frames(text: &str) -> Option<String> {
    if !decimal(text) {
        return None;
    }
    let mut count = text.parse::<u64>().ok()?.to_string();
    let mut pos = count.len();
    while pos > 3 {
        pos -= 3;
        count.insert(pos, ',');
    }
    Some(count)
}

fn tape(line: &str) -> Option<String> {
    let (_, tail) = line.strip_prefix("tape ")?.rsplit_once(" (")?;
    let (count, digest) = tail.split_once(" frames); digest ")?;
    if digest.is_empty() || digest.contains(char::is_whitespace) {
        return None;
    }
    Some(format!("{} frames, digest {digest}", frames(count)?))
}

fn chapter(line: &str) -> Option<(&str, String, &str, &str)> {
    let (id, rest) = line.strip_prefix("chapter ")?.split_once(": ")?;
    let (count, rest) = rest.split_once(" frames, ")?;
    let (battles, rest) = rest.split_once(" battles, ")?;
    let (_, party) = rest.rsplit_once("party ")?;
    if id.is_empty() || id.contains(char::is_whitespace) || !decimal(battles) {
        return None;
    }
    Some((id, frames(count)?, battles, party))
}

fn last_battle(run: &Path) -> Option<String> {
    let report = read_json(run.join("report.json").to_str()?).ok()?;
    let battle = report["battles"].as_array()?.last()?;
    let kind = battle["kind"].as_str()?;
    let id = battle["id"].as_u64()?;
    let mut party = Vec::new();
    for member in battle["party_at_end"].as_array()? {
        let name = member["name"].as_str()?;
        let hp = member["hp"].as_i64()?;
        let max = member["max_hp"].as_i64()?;
        party.push(format!("{name} {hp}/{max}"));
    }
    (!party.is_empty()).then(|| format!("last battle: {kind} {id}; party {}", party.join(", ")))
}

pub(super) fn summarize(run: &Path) {
    let name = run.file_name().unwrap_or_default().to_string_lossy();
    let Ok(bytes) = fs::read(run.join("out.log")) else {
        println!("== {name}: no out.log");
        return;
    };
    let log = String::from_utf8_lossy(&bytes);
    let tape = log.lines().find_map(tape);
    let halt = log.lines().find(|line| line.starts_with("HALTED"));
    print!("== {name}: {}", tape.as_deref().unwrap_or("no tape"));
    if let Some(line) = halt {
        println!("; {line}");
    } else if log.lines().any(|line| line == "COMPLETED") {
        println!("; completed");
    } else {
        println!();
    }
    let mut current = "None";
    for line in log.lines() {
        if let Some((id, count, battles, party)) = chapter(line) {
            current = id;
            if id.contains("training") {
                println!("   {id}: {count} frames, {battles} battles; {party}");
            }
        } else if let Some(event) = line.strip_prefix("  event battle ")
            && let Some((number, _)) = event.split_once(": ")
            && decimal(number)
        {
            println!("   {current} event battle {event}");
        }
    }
    if halt.is_some()
        && let Some(last) = last_battle(run)
    {
        println!("   {last}");
    }
}
