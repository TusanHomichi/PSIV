use super::*;

fn text(s: &str) -> Json {
    Json::object().with("text", s)
}

fn code(c: &str) -> Json {
    Json::object().with("ctrl", c)
}

fn pages(segments: &[Json]) -> Vec<(Vec<String>, String)> {
    paginate(segments)
        .unwrap()
        .iter()
        .map(|p| {
            let v = serde_json::Value::try_from(p).unwrap();
            (
                v["lines"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|l| l.as_str().unwrap().to_owned())
                    .collect(),
                v["end"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn two_full_lines_fill_a_window_and_the_rest_ends_the_entry() {
    let long = "a".repeat(64) + "b";
    let got = pages(&[text(&long)]);
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].1, "full");
    assert_eq!(got[0].0, vec!["a".repeat(32), "a".repeat(32)]);
    assert_eq!(got[1], (vec!["b".to_owned()], "end".to_owned()));
}

#[test]
fn a_preamble_event_shows_nothing_and_a_wait_swallows_nothing_after_it() {
    assert!(pages(&[code("0xFA"), code("0xF6"), text("x")]).is_empty());
    let got = pages(&[code("0xF3"), text("hi"), code("0xFD"), text("yo")]);
    assert_eq!(got[0], (vec!["hi".to_owned()], "wait".to_owned()));
    assert_eq!(got[1], (vec!["yo".to_owned()], "end".to_owned()));
}

#[test]
fn a_full_line_swallows_a_newline_landing_on_it() {
    let got = pages(&[text(&"a".repeat(32)), code("0xFC"), text("b")]);
    assert_eq!(got[0].0, vec!["a".repeat(32), "b".to_owned()]);
}

#[test]
fn a_wait_of_zero_frames_is_256_and_fb_is_refused() {
    let seg = Json::object()
        .with("ctrl", "0xF9")
        .with("operands", vec![0u8]);
    let out = serde_json::Value::try_from(&control_segment(&seg).unwrap()).unwrap();
    assert_eq!(out["frames"], 256);
    assert!(control_segment(&code("0xFB")).is_err());
}

#[test]
fn a_control_missing_its_code_operand_or_field_is_refused_not_zeroed() {
    let refused = |segment: Json| control_segment(&segment).unwrap_err().0;
    assert!(refused(Json::object()).contains("has no code"));
    assert!(refused(code("F9")).contains("not a 0x byte"));
    assert!(refused(code("0xF9")).contains("has no operand 0"));
    let one = |c: &str| code(c).with("operands", vec![1u8]);
    assert!(refused(one("0xF6")).contains("has no operand 1"));
    assert!(refused(one("0xF4")).contains("has no portrait_id"));
    assert!(refused(one("0xF2")).contains("has no action"));
    assert!(
        refused(code("0xF5").with("operands", vec![Json::Null, Json::Null]))
            .contains("is not a byte")
    );
    assert!(paginate(&[Json::object()]).is_err());
}
