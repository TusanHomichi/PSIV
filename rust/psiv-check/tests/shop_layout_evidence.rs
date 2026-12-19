//! Piata shop and inn evidence. Tape and document pins always run. The local
//! gate and checkouts with local inputs require all twenty captures. A clean
//! checkout exercises the same checks with synthetic files.

use std::{fs, io::ErrorKind, path::Path};

use psiv_core::{Tape, TapeError};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd, TextMergeWithOffset};
use serde_json::{Value, json};

const STATE_FRAMES: [(&str, u64); 10] = [
    ("shop_piata_open", 9461),
    ("shop_piata_greeting", 9581),
    ("shop_piata_buy_list", 10309),
    ("shop_piata_buy_confirm", 10433),
    ("shop_piata_sell_list", 10929),
    ("shop_piata_sell_confirm", 11053),
    ("shop_piata_sell_yesno", 11173),
    ("shop_piata_inn_greeting", 9429),
    ("shop_piata_inn_confirm", 10152),
    ("shop_piata_inn_night", 10576),
];

const STATES: &str = "oracle/states";
const LAYOUTS: &str = "oracle/layouts";
const STATE_KIND: &str = "psiv_oracle_state";
const LAYOUT_KIND: &str = "psiv_battle_layout";

const SHOP_TAPE: &str = "oracle/tapes/23_piata_shop_reach.tape";
const SHOP_MARKS: [&str; 6] = [
    "trigger_item_shop",
    "greeting_drawn",
    "buy_list",
    "quantity_screen",
    "sell_list",
    "sell_yes",
];
const INN_TAPE: &str = "oracle/tapes/26_piata_inn_reach.tape";
const INN_MARKS: [&str; 4] = [
    "trigger_piata_inn",
    "inn_greeting_drawn",
    "rest_confirm",
    "night_wake",
];

const RECORD: &str = "docs/camp/SHOP_LAYOUT_DECODED.md";

fn tracked(name: &str) -> String {
    fs::read_to_string(psiv_testkit::repo_root().join(name))
        .unwrap_or_else(|error| panic!("{name}: {error}"))
}

fn missing_marks<'m>(text: &str, marks: &[&'m str]) -> Result<Vec<&'m str>, TapeError> {
    let tape = Tape::parse(text)?;
    Ok(marks
        .iter()
        .copied()
        .filter(|mark| {
            !tape
                .steps()
                .iter()
                .any(|step| step.mark.as_deref() == Some(*mark))
        })
        .collect())
}

#[test]
fn the_reach_tapes_keep_the_required_marks() {
    for (tape, marks) in [(SHOP_TAPE, &SHOP_MARKS[..]), (INN_TAPE, &INN_MARKS[..])] {
        let missing =
            missing_marks(&tracked(tape), marks).unwrap_or_else(|error| panic!("{tape}: {error}"));
        assert!(missing.is_empty(), "{tape}: no step is marked {missing:?}");
    }
}

#[test]
fn marks_must_match_whole_step_labels() {
    let tape = "4 . kept\n\
                4 C kept_longer\n\
                4 . # in_comment\n\
                # only_in_comment\n\
                repeat 2\n\
                4 B in_repeat\n\
                end\n";
    assert_eq!(
        missing_marks(
            tape,
            &[
                "kept",
                "in_repeat",
                "kept_long",
                "in_comment",
                "only_in_comment",
                "absent"
            ]
        ),
        Ok(vec!["kept_long", "in_comment", "only_in_comment", "absent"])
    );
}

#[test]
fn a_tape_that_does_not_parse_fails() {
    assert!(missing_marks("4 X kept\n", &["kept"]).is_err());
    assert!(missing_marks("repeat 2\n4 . kept\n", &["kept"]).is_err());
}

const PINS: [&str; 8] = [
    "`(47,51)`",
    "`(63,51)`",
    "`MONEY`",
    "`BUY_QUANTITY`",
    "`SELL_PANE`",
    "`INN_CONFIRM`",
    "rust/psiv-oracle/src/decode_layout/",
    "PROVISIONAL",
];

// A pin must appear verbatim in visible prose or inline code. Ignore
// link destinations, HTML comments and fenced examples.
fn missing_pins(text: &str) -> Vec<&'static str> {
    let events = Parser::new_ext(text, Options::ENABLE_TABLES).into_offset_iter();
    let mut missing = PINS.to_vec();
    let mut block = false;
    for (event, range) in TextMergeWithOffset::new(events) {
        match event {
            Event::Start(Tag::CodeBlock(_)) => block = true,
            Event::End(TagEnd::CodeBlock) => block = false,
            Event::Code(code) => missing.retain(|pin| {
                if pin.starts_with('`') {
                    code.as_ref() != pin.trim_matches('`') || !text[range.clone()].contains(pin)
                } else {
                    !code.contains(pin) || !text[range.clone()].contains(pin)
                }
            }),
            Event::Text(visible) if !block => missing.retain(|pin| {
                pin.starts_with('`') || !visible.contains(pin) || !text[range.clone()].contains(pin)
            }),
            _ => {}
        }
    }
    missing
}

#[test]
fn the_decode_record_pins_camera_remap_and_windows() {
    let missing = missing_pins(&tracked(RECORD));
    assert!(missing.is_empty(), "{RECORD} does not show {missing:?}");
}

#[test]
fn hidden_text_and_partial_code_spans_do_not_count() {
    let record = PINS.join("\n\n");
    assert!(missing_pins(&record).is_empty());
    for pin in PINS {
        let mut hidden = vec![
            String::new(),
            format!("<!-- {pin} -->"),
            format!("<div>\n{pin}\n</div>"),
            format!("```text\n{pin}\n```"),
            format!("    {pin}"),
        ];
        if pin.starts_with('`') {
            let code = pin.trim_matches('`');
            hidden.extend([
                code.to_owned(),
                format!("`` {code} ``"),
                format!("`{code} and more`"),
            ]);
        } else {
            hidden.push(format!("[link]({pin}) and ![image](<{pin}>)"));
        }
        for replacement in hidden {
            assert_eq!(
                missing_pins(&record.replace(pin, &replacement)),
                [pin],
                "{replacement}"
            );
        }
    }
}

// Both gate tiers run their commands under the exclusive PSIV lock. Keep
// capture checks mandatory there even if every input link has disappeared.
fn captures_required(root: &Path, exclusive: bool) -> bool {
    exclusive
        || [psiv_check::event_census::ROM, STATES, LAYOUTS]
            .iter()
            .any(|name| {
                match root.join(name).symlink_metadata() {
                    Ok(_) => true, // Includes a dangling link.
                    Err(e) if e.kind() == ErrorKind::NotFound => false,
                    Err(e) => panic!("cannot check {name}: {e}"),
                }
            })
}

fn screen() -> Value {
    json!({"width_pixels":320,"height_pixels":224,"width_cells":40,"height_cells":28})
}

fn check_state(state: &Value, frame: u64) -> Result<(), &'static str> {
    if state["kind"] != STATE_KIND {
        return Err("kind");
    }
    if state["frame"].as_u64() != Some(frame) {
        return Err("frame");
    }
    if state["visible_screen"] != screen() {
        return Err("visible_screen");
    }
    Ok(())
}

fn check_layout(layout: &Value) -> Result<(), &'static str> {
    if layout["kind"] != LAYOUT_KIND {
        return Err("kind");
    }
    if layout["self_check"]["passed"].as_bool() != Some(true) {
        return Err("self_check.passed");
    }
    Ok(())
}

fn problems(
    root: &Path,
    dir: &str,
    check: fn(&Value, u64) -> Result<(), &'static str>,
) -> Vec<String> {
    let mut errors = Vec::new();
    for (name, frame) in STATE_FRAMES {
        let file = format!("{dir}/{name}.json");
        // Diagnostics identify the offending field without printing capture data.
        let result = fs::read(root.join(&file))
            .map_err(|_| "unreadable file")
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).map_err(|_| "invalid JSON"))
            .and_then(|value| check(&value, frame));
        if let Err(problem) = result {
            errors.push(format!("{file}: {problem}"));
        }
    }
    errors
}

fn check_captures(dir: &str, check: fn(&Value, u64) -> Result<(), &'static str>) {
    let root = psiv_testkit::repo_root();
    let exclusive = std::env::var_os("PSIV_HEAVY_LOCK_HELD").is_some()
        && matches!(
            std::env::var("PSIV_HEAVY_LOCK_CLASS").as_deref(),
            Err(_) | Ok("" | "exclusive")
        );
    if !captures_required(&root, exclusive) {
        eprintln!("source-only checkout, skipping {dir} capture checks");
        return;
    }
    let errors = problems(&root, dir, check);
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn every_captured_state_has_the_recorded_frame_and_screen() {
    check_captures(STATES, check_state);
}

#[test]
fn every_decoder_layout_is_present_and_self_checked() {
    check_captures(LAYOUTS, |value, _| check_layout(value));
}

fn state(frame: u64) -> Value {
    json!({"kind":STATE_KIND,"frame":frame,"visible_screen":screen()})
}

fn layout() -> Value {
    json!({"kind":LAYOUT_KIND,"self_check":{"passed":true}})
}

#[test]
fn each_pinned_state_field_is_checked() {
    let frame = 100;
    let good = state(frame);
    assert_eq!(check_state(&good, frame), Ok(()));
    for field in ["kind", "frame", "visible_screen"] {
        let mut bad = good.clone();
        bad.as_object_mut().unwrap().remove(field);
        assert_eq!(check_state(&bad, frame), Err(field));
    }
    for kind in [Value::Null, json!(LAYOUT_KIND)] {
        let mut bad = good.clone();
        bad["kind"] = kind;
        assert_eq!(check_state(&bad, frame), Err("kind"));
    }
    for value in [json!(99), json!(101), json!(100.0), json!("100")] {
        let mut bad = good.clone();
        bad["frame"] = value;
        assert_eq!(check_state(&bad, frame), Err("frame"));
    }
    for (key, value) in [
        ("width_pixels", json!(320.0)),
        ("width_pixels", json!(256)),
        ("height_pixels", json!(240)),
        ("width_cells", json!(32)),
        ("height_cells", json!(30)),
        ("depth", json!(1)),
    ] {
        let mut bad = good.clone();
        bad["visible_screen"][key] = value;
        assert_eq!(check_state(&bad, frame), Err("visible_screen"));
    }
    let mut bad = good;
    bad["visible_screen"]
        .as_object_mut()
        .unwrap()
        .remove("height_cells");
    assert_eq!(check_state(&bad, frame), Err("visible_screen"));
    assert!(check_state(&json!([STATE_KIND, frame, screen()]), frame).is_err());
}

#[test]
fn each_pinned_layout_field_is_checked() {
    assert_eq!(check_layout(&layout()), Ok(()));
    for bad in [
        json!({}),
        json!({"kind":STATE_KIND}),
        json!([LAYOUT_KIND,{"passed":true}]),
    ] {
        assert_eq!(check_layout(&bad), Err("kind"));
    }
    assert!(check_layout(&json!({"kind":LAYOUT_KIND})).is_err());
    for verdict in [
        json!({}),
        Value::Null,
        json!([true]),
        json!({"passed":null}),
        json!({"passed":false}),
        json!({"passed":1}),
        json!({"passed":"true"}),
    ] {
        assert_eq!(
            check_layout(&json!({"kind":LAYOUT_KIND,"self_check":verdict})),
            Err("self_check.passed")
        );
    }
}

#[test]
fn every_capture_must_be_present_readable_and_valid() {
    let root = psiv_testkit::scratch_dir("shop-captures");
    for dir in [STATES, LAYOUTS] {
        fs::create_dir_all(root.join(dir)).unwrap();
        let verify = || {
            if dir == STATES {
                problems(&root, dir, check_state)
            } else {
                problems(&root, dir, |value, _| check_layout(value))
            }
        };
        assert_eq!(verify().len(), STATE_FRAMES.len());
        for (name, frame) in STATE_FRAMES {
            let value = if dir == STATES {
                state(frame)
            } else {
                layout()
            };
            fs::write(root.join(format!("{dir}/{name}.json")), value.to_string()).unwrap();
        }
        assert!(verify().is_empty());
        for (name, _) in STATE_FRAMES {
            let file = format!("{dir}/{name}.json");
            let path = root.join(&file);
            let good = fs::read(&path).unwrap();
            fs::remove_file(&path).unwrap();
            let missing = format!("{file}: unreadable file");
            assert_eq!(verify(), [missing.as_str()]);
            fs::create_dir(&path).unwrap();
            assert_eq!(verify(), [missing.as_str()]);
            fs::remove_dir(&path).unwrap();
            for bytes in [&b""[..], b"{", b"[]", b"{\"kind\":\"\xff\"}"] {
                fs::write(&path, bytes).unwrap();
                let errors = verify();
                assert_eq!(errors.len(), 1);
                assert!(errors[0].starts_with(&file));
            }
            fs::write(path, good).unwrap();
        }
        assert!(verify().is_empty());
    }
}

#[test]
fn source_only_checkouts_skip_unless_the_run_is_exclusive() {
    let root = psiv_testkit::scratch_dir("shop-empty");
    fs::create_dir(root.join("oracle")).unwrap();
    assert!(!captures_required(&root, false));
    assert!(captures_required(&root, true));
    for item in [psiv_check::event_census::ROM, STATES, LAYOUTS] {
        let path = root.join(item);
        fs::write(&path, "").unwrap();
        assert!(captures_required(&root, false));
        fs::remove_file(&path).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("gone"), &path).unwrap();
            assert!(captures_required(&root, false));
            fs::remove_file(&path).unwrap();
        }
    }
}
