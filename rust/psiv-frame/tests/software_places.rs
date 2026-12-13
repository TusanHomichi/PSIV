//! The menu layers use mounted window geometry, and the same frame can
//! be rendered repeatedly without touching the runtime. No cartridge inputs.
use psiv_core::{JobColour, JobRow};
use psiv_data::{GameData, ShipWindow};
use psiv_frame::camp::DestinationPicture;
use psiv_frame::overview::world_map;
use psiv_frame::{HEIGHT, Layer, Rect, WIDTH};
use psiv_runtime::{DestinationPhase, DestinationView, JobBoardView, WorldMapView};
use serde_json::json;
use std::fs;

#[path = "support/menu.rs"]
mod menu;
use menu::{plane, sheet};

const SELECTED: [u8; 3] = [4, 64, 0];
const HOLLOW: [u8; 3] = [4, 56, 0];
fn cell(layer: &Layer, x: usize, y: usize) -> Option<[u8; 3]> {
    layer
        .covered(Rect::new((x * 8) as i32, (y * 8) as i32, 8, 8))
        .ok()?;
    layer.pixel(x * 8, y * 8)
}

#[test]
fn guild_rows_follow_their_cram_lines_after_the_window_is_open() {
    let data = GameData::load(&psiv_testkit::sandbox_pack()).unwrap();
    let chrome = menu::chrome(&data);
    let mut guild = data.guild().unwrap().clone();
    guild.window = ShipWindow {
        id: 11,
        x: 2,
        y: 3,
        width: 16,
        height: 9,
    };
    guild.names = vec!["A A".into(), "B B".into(), "C C".into()];
    guild.pending = "D D".into();
    let mut view = JobBoardView {
        columns: 4,
        rows: vec![
            JobRow {
                colour: JobColour::Open,
                pending: false,
            },
            JobRow {
                colour: JobColour::Done,
                pending: false,
            },
            JobRow {
                colour: JobColour::Closed,
                pending: true,
            },
        ],
        cursor: 1,
        cursor_lit: false,
        stamped: None,
    };
    let partial = chrome.guild_board(&guild, &view);
    assert!(partial.done.is_empty() && partial.closed.is_empty());
    let partial = plane(&partial.window);
    partial.covered(Rect::new(64, 24, 32, 72)).unwrap();
    assert_eq!(cell(&partial, 7, 3), None);
    assert_eq!(cell(&partial, 12, 3), None);

    view.columns = 16;
    let list = chrome.guild_board(&guild, &view);
    let base = plane(&list.window);
    let done = plane(&list.done);
    let pending = plane(&list.closed);
    let letter = |c| plane(&[chrome.glyph(c, (0, 0)).unwrap()]).pixel(0, 0);
    assert_eq!(cell(&base, 5, 4), letter('A'));
    assert_eq!(cell(&done, 5, 6), letter('B'));
    assert_eq!(cell(&pending, 5, 8), letter('D'));
    assert_eq!(cell(&done, 5, 4), None);
    assert_eq!(cell(&pending, 5, 6), None);
    assert_eq!(cell(&pending, 6, 8), None);
    assert_eq!(cell(&base, 6, 8), Some([1, 0, 0]));
    assert_eq!(cell(&base, 3, 6), Some(HOLLOW));
    view.stamped = Some(0);
    view.cursor_lit = true;
    let chosen = chrome.guild_board(&guild, &view);
    let selected = plane(&chosen.window);
    assert_eq!(cell(&selected, 3, 4), Some(SELECTED));
    assert_eq!(cell(&selected, 3, 6), Some(SELECTED));
    assert_eq!(cell(&selected, 3, 8), Some(HOLLOW));
    assert_eq!(plane(&chosen.done).rgb(), done.rgb());
    assert_eq!(plane(&chosen.closed).rgb(), pending.rgb());
    guild.names.clear();
    let broken = chrome.guild_board(&guild, &view);
    assert_eq!(broken.missing_names, [0, 1]);
    assert_eq!(plane(&broken.closed).rgb(), pending.rgb());
}

fn planets() -> WorldMapView {
    WorldMapView {
        world: 0,
        name: "NEW".into(),
        png: "synthetic.png".into(),
        width: 256,
        height: 256,
        scroll_y_enabled: true,
        scroll_x: 253,
        scroll_y: 252,
        marker_x: 0,
        marker_y: 1,
        blink_on: false,
    }
}

#[test]
fn a_wrapping_overview_and_marker_repeat_in_screen_space() {
    let view = planets();
    let img = sheet(256, 256, 1);
    let first = world_map(&view, Some(&img));
    let background = first.layer();
    background.covered(Rect::new(0, 0, 320, 224)).unwrap();
    for x in 0..WIDTH {
        for y in 0..HEIGHT {
            assert_eq!(
                background.pixel(x, y),
                Some([1, (x + 253) as u8, (y + 252) as u8])
            );
        }
    }
    let lit = world_map(
        &WorldMapView {
            blink_on: true,
            ..view.clone()
        },
        Some(&img),
    )
    .layer();
    for x in [3, 259] {
        assert_eq!(lit.pixel(x, 5), Some([242, 51, 51]));
        assert_eq!(lit.pixel(x + 1, 6), Some([242, 51, 51]));
        assert_eq!(lit.pixel(x - 1, 4), Some([255; 3]));
        assert_eq!(lit.pixel(x + 2, 7), Some([255; 3]));
        assert_eq!(lit.pixel(x + 3, 7), background.pixel(x + 3, 7));
    }
    assert_eq!(world_map(&view, Some(&img)), first);
}

#[test]
fn a_short_overview_is_letterboxed_and_its_marker_clips_at_the_screen_edges() {
    let mut view = WorldMapView {
        world: 1,
        height: 128,
        scroll_y_enabled: false,
        scroll_x: 0,
        scroll_y: -48,
        marker_x: 0,
        marker_y: 0,
        blink_on: true,
        ..planets()
    };
    let img = sheet(256, 128, 1);
    let layer = world_map(&view, Some(&img)).layer();
    for y in [0, 47, 176, 223] {
        assert_eq!(layer.pixel(20, y), Some([0; 3]));
    }
    assert_eq!(layer.pixel(319, 48), Some([1, 63, 0]));
    assert_eq!(layer.pixel(319, 175), Some([1, 63, 127]));
    assert_eq!(layer.pixel(0, 48), Some([242, 51, 51]));
    assert_eq!(layer.pixel(2, 47), Some([255; 3]));
    view.marker_y = 176;
    let missing = world_map(&view, None);
    assert!(
        missing
            .rgba()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel == &[0, 0, 0, 255])
    );
    view.marker_y = 175;
    view.marker_x = 63;
    let edge = world_map(&view, None).layer();
    assert_eq!(edge.pixel(319, 223), Some([242, 51, 51]));
    assert_eq!(edge.pixel(318, 222), Some([255; 3]));
}

#[test]
fn the_planet_label_has_a_minimum_inside_width_and_grows_with_the_name() {
    let data = GameData::load(&psiv_testkit::sandbox_pack()).unwrap();
    let chrome = menu::chrome(&data);
    for (name, width) in [("A", 9), ("TESTING", 9), ("ABCDEFGHIJ", 12)] {
        let v = WorldMapView {
            name: name.into(),
            ..planets()
        };
        let layer = plane(&chrome.world_label(&v));
        layer.covered(Rect::new(8, 8, width * 8, 24)).unwrap();
        assert_eq!(cell(&layer, 1 + width as usize, 1), None);
        assert!(cell(&layer, 2, 2).is_some());
    }
}

fn ship() -> GameData {
    let root = psiv_testkit::scratch_dir("destinations");
    let pack = root.join("game");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), &pack);
    let path = pack.join("manifest.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let record = json!({
        "kind":"ship_menu","format_version":1,"rom_sha256":manifest["rom"]["sha256"],
        "palette":(0..32).map(|i|json!({"rgb":[i,0,0]})).collect::<Vec<_>>(),
        "colors":{"dark":[0,0,0],"highlight":[255,255,255]},
        "windows":[
            {"id":5,"x":1,"y":1,"width":16,"height":6},
            {"id":7,"x":20,"y":6,"width":10,"height":5}
        ],
        "place_windows":(0..9).map(|id|json!({"id":id,"x":3,"y":12,"width":6+id,"height":3})).collect::<Vec<_>>(),
        "prompt":"A","confirm_suffix":[], "names":["B","C","D","E","F","G"],
        "backgrounds":(0..8).map(|covers|json!({"covers":covers,"file":format!("{covers}.idx")})).collect::<Vec<_>>()
    });
    let bytes = serde_json::to_vec(&record).unwrap();
    manifest["ship_menu"] = json!({"path":"menu.json","sha256":kit_oracle::sha256(&bytes)});
    fs::write(pack.join("menu.json"), bytes).unwrap();
    fs::write(path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    for index in 0..8u8 {
        let mut pixels = vec![index; WIDTH * HEIGHT];
        pixels[1] = 7;
        pixels[2] = 8;
        fs::write(pack.join(format!("{index}.idx")), pixels).unwrap();
    }
    GameData::load(&pack).unwrap()
}

fn destination() -> DestinationView {
    DestinationView {
        prompt_columns: 16,
        list_columns: 10,
        prompt_ready: true,
        rows: vec![0, 1],
        cursor: 1,
        phase: DestinationPhase::Choosing,
        mask: 0,
        rykros_known: false,
        blink: false,
        cursor_visible: true,
        typed: String::new(),
    }
}

#[test]
fn the_prompt_and_list_have_independent_widths_and_hold_the_selection_through_closing() {
    let data = ship();
    let chrome = menu::chrome(&data);
    let menu = data.ship_menu().unwrap();
    let mut v = destination();
    let picture = |view: &DestinationView| plane(&chrome.destination(menu, Some(view), None));
    v.phase = DestinationPhase::Opening;
    v.prompt_columns = 6;
    v.prompt_ready = false;
    v.list_columns = 4;
    let opening = picture(&v);
    opening.covered(Rect::new(48, 8, 48, 48)).unwrap();
    opening.covered(Rect::new(184, 48, 32, 40)).unwrap();
    assert_eq!(cell(&opening, 5, 1), None);
    assert_eq!(cell(&opening, 22, 6), None);
    assert_eq!(cell(&opening, 21, 7), None);
    v = destination();
    let menu_page = picture(&v);
    assert_eq!(cell(&menu_page, 21, 7), Some(HOLLOW));
    assert_eq!(cell(&menu_page, 21, 9), Some(SELECTED));
    let glyph = |c| plane(&[chrome.glyph(c, (0, 0)).unwrap()]).pixel(0, 0);
    assert_eq!(cell(&menu_page, 2, 2), glyph('A'));
    assert_eq!(cell(&menu_page, 23, 9), glyph('C'));
    v.cursor_visible = false;
    assert_eq!(cell(&picture(&v), 21, 9), Some(HOLLOW));
    v.typed = "D\nE".into();
    for phase in [DestinationPhase::Confirmed, DestinationPhase::Closing] {
        v.phase = phase;
        let msg = picture(&v);
        assert_eq!(cell(&msg, 21, 9), Some(SELECTED));
        assert_eq!(cell(&msg, 2, 2), glyph('D'));
        assert_eq!(cell(&msg, 2, 4), glyph('E'));
    }
    v.phase = DestinationPhase::Fading;
    assert!(chrome.destination(menu, Some(&v), Some("DC")).is_empty());
    assert!(chrome.destination(menu, None, None).is_empty());
    let arrival = plane(&chrome.destination(menu, None, Some("DC")));
    arrival.covered(Rect::new(24, 96, 48, 24)).unwrap();
    assert_eq!(cell(&arrival, 5, 13), glyph('D'));
    assert_eq!(cell(&arrival, 2, 2), None);
}

#[test]
fn the_destination_background_takes_the_cover_set_and_live_palette_from_the_same_snapshot() {
    let data = ship();
    let menu = data.ship_menu().unwrap();
    let mut v = destination();
    let initial = DestinationPicture::new(&v, &[0; 64]);
    assert_eq!(initial.covers(), 7);
    let pixels = initial.rgba(menu).unwrap();
    assert_eq!(&pixels[..4], &[7, 0, 0, 255]);
    v.mask = 0xff;
    v.rykros_known = true;
    v.blink = true;
    let lit = DestinationPicture::new(&v, &[0; 64]);
    assert_eq!(lit.covers(), 0);
    assert_ne!(initial, lit);
    let new = lit.rgba(menu).unwrap();
    assert_eq!(
        &new[..12],
        &[0, 0, 0, 255, 7, 0, 0, 255, 255, 255, 255, 255]
    );
    assert_eq!(DestinationPicture::new(&v, &[0xeee; 64]), lit);
    v.phase = DestinationPhase::Fading;
    let fade = DestinationPicture::new(&v, &[0; 64]);
    assert_ne!(fade, lit);
    assert_eq!(
        &fade.rgba(menu).unwrap()[..12],
        &[0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255]
    );
    assert_eq!(initial.rgba(menu).unwrap(), pixels);
}
