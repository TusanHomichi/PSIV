//! Oracle tape format (`oracle/host/tape.c`) and composed input policies.
//!
//! Ported from `oracle/force/tape.py` (kept on disk for `oracle/force/` until
//! Bucket 2.7).

/// One `C` press per 16 frames: 4 held, 12 released.
pub const PRESS_FRAMES: i64 = 4;
pub const RELEASE_FRAMES: i64 = 12;
/// Frames of log kept after the battle's last in-battle frame.
pub const TAIL_FRAMES: i64 = 60;
/// Bounded probe repeat count matching `oracle/force/tape.py`.
pub const PROBE_REPEATS: usize = 200;

/// One expanded tape step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub frames: i64,
    pub buttons: String,
    pub mark: String,
}

impl Step {
    #[must_use]
    pub fn new(frames: i64, buttons: impl Into<String>, mark: impl Into<String>) -> Self {
        Self {
            frames,
            buttons: buttons.into(),
            mark: mark.into(),
        }
    }
}

/// Expand a tape's `repeat N` / `end` blocks into flat frame-ordered steps.
pub fn expand_tape(text: &str) -> Result<Vec<Step>, String> {
    let mut steps: Vec<Step> = Vec::new();
    let mut stack: Vec<(usize, usize)> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with("repeat") {
            let count_str = line
                .split_whitespace()
                .nth(1)
                .ok_or_else(|| format!("repeat line missing count: {line:?}"))?;
            let count = count_str
                .parse::<usize>()
                .map_err(|_| format!("invalid repeat count in {line:?}"))?;
            stack.push((steps.len(), count));
            continue;
        }
        if line == "end" {
            let Some((start, count)) = stack.pop() else {
                return Err("tape has an 'end' without 'repeat'".to_owned());
            };
            let block: Vec<Step> = steps[start..].to_vec();
            for _ in 1..count {
                steps.extend(block.iter().cloned());
            }
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 2 {
            return Err(format!("tape line is not '<frames> <buttons>': {line:?}"));
        }
        let frames = parts[0]
            .parse::<i64>()
            .map_err(|_| format!("invalid frame count in {line:?}"))?;
        if frames < 1 {
            return Err(format!("tape line has no frames: {line:?}"));
        }
        let mark = parts.get(2).copied().unwrap_or("");
        steps.push(Step::new(frames, parts[1], mark));
    }
    if !stack.is_empty() {
        return Err("tape ends inside a 'repeat' block".to_owned());
    }
    if steps.is_empty() {
        return Err("tape has no steps".to_owned());
    }
    Ok(steps)
}

/// Total frame count across `steps`.
#[must_use]
pub fn tape_frames(steps: &[Step]) -> i64 {
    steps.iter().map(|s| s.frames).sum()
}

/// Render steps back into tape text, merging adjacent markless equal-button runs.
#[must_use]
pub fn emit_tape(steps: &[Step], header: &str) -> String {
    let mut lines: Vec<Step> = Vec::new();
    for step in steps {
        if step.frames <= 0 {
            continue;
        }
        if let Some(last) = lines.last_mut()
            && step.mark.is_empty()
            && last.mark.is_empty()
            && last.buttons == step.buttons
        {
            last.frames += step.frames;
            continue;
        }
        lines.push(step.clone());
    }
    let mut out = String::from(header);
    for s in lines {
        out.push_str(&s.frames.to_string());
        out.push(' ');
        out.push_str(&s.buttons);
        if !s.mark.is_empty() {
            out.push(' ');
            out.push_str(&s.mark);
        }
        out.push('\n');
    }
    out
}

/// Return steps covering frames `1..=upto` (1-based, inclusive).
#[must_use]
pub fn trim_tape(steps: &[Step], upto: i64) -> Vec<Step> {
    let mut out = Vec::new();
    let mut frame = 1i64;
    for step in steps {
        if frame > upto {
            break;
        }
        let take = step.frames.min(upto - frame + 1);
        out.push(Step::new(take, step.buttons.as_str(), step.mark.as_str()));
        frame += step.frames;
    }
    out
}

/// Build the scripted input policy as tape steps (`"attack"` or `"defend"`).
pub fn policy_steps(name: &str, repeats: usize) -> Result<Vec<Step>, String> {
    match name {
        "attack" => {
            let mut out = Vec::with_capacity(repeats * 2);
            for _ in 0..repeats {
                out.push(Step::new(PRESS_FRAMES, "C", ""));
                out.push(Step::new(RELEASE_FRAMES, ".", ""));
            }
            Ok(out)
        }
        "defend" => {
            let mut block = Vec::with_capacity(12);
            block.push(Step::new(PRESS_FRAMES, "C", ""));
            block.push(Step::new(RELEASE_FRAMES, ".", ""));
            for _ in 0..4 {
                block.push(Step::new(PRESS_FRAMES, "R", ""));
                block.push(Step::new(10, ".", ""));
            }
            block.push(Step::new(PRESS_FRAMES, "C", ""));
            block.push(Step::new(RELEASE_FRAMES, ".", ""));
            let mut out = Vec::with_capacity(repeats * block.len());
            for _ in 0..repeats {
                out.extend(block.iter().cloned());
            }
            Ok(out)
        }
        other => Err(format!("unknown policy {other:?} (attack, defend)")),
    }
}

/// Field prefix (`1..=cut`) + optional delay + policy + tail.
pub fn compose(
    base_steps: &[Step],
    cut: i64,
    delay: i64,
    repeats: usize,
    policy: &str,
) -> Result<Vec<Step>, String> {
    let mut steps = trim_tape(base_steps, cut);
    if delay != 0 {
        steps.push(Step::new(delay, ".", "delay"));
    }
    steps.extend(policy_steps(policy, repeats)?);
    steps.push(Step::new(TAIL_FRAMES * 10, ".", "policy_end"));
    Ok(steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_trim_emit_and_compose_round_trip() {
        let src = "# header\nrepeat 2\n4 C\n12 .\nend\n10 R walk\n";
        let steps = expand_tape(src).unwrap();
        assert_eq!(tape_frames(&steps), 42);
        let trimmed = trim_tape(&steps, 20);
        assert_eq!(tape_frames(&trimmed), 20);
        let merged = emit_tape(
            &[
                Step::new(4, ".", ""),
                Step::new(6, ".", ""),
                Step::new(2, ".", "mark"),
            ],
            "# h\n",
        );
        assert_eq!(merged, "# h\n10 .\n2 . mark\n");
        let composed = compose(&steps, 16, 5, 1, "defend").unwrap();
        assert_eq!(composed.last().unwrap().mark, "policy_end");
        assert!(expand_tape("end\n").is_err());
        assert!(expand_tape("repeat 2\n4 C\n").is_err());
        assert!(policy_steps("invalid", 1).is_err());
    }
}
