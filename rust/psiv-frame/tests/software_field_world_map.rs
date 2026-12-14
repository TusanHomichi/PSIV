//! Observed field + overworld planet map (`WorldMapScreen`) composition tests
//! on the committed MIT sandbox pack (zero-ROM, runs in hosted CI):
//!
//! - Motavia 256x256 2D wrapping scroll + blinking party marker + planet label
//!   box on CRAM line 2;
//! - Dezolis 256x128 letterboxed horizontal-only scroll (`scroll_y == -48`);
//! - repeated-draw and skipped-draw controls, dismiss back to wrapping field;
//! - bare snapshot refusals (`Renderer::render`, `map_layer`, `field_layer`),
//!   observed `field_layer` refusal, missing/corrupt image refusal, live CRAM
//!   line-2 label recolouring, poison-flash refusal, and negative pixel
//!   perturbations.

use std::fs;
use std::path::Path;

use psiv_compare::{Mismatch, Region, Rgb, first_mismatch};
use psiv_core::{CharId, GameState, RetailLocation, RetailSave};
use psiv_data::color::cram_rgb;
use psiv_data::{GameData, PackOverlay};
use psiv_frame::animation::FieldAnimation;
use psiv_frame::field::field_layer;
use psiv_frame::map::map_layer;
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::{Renderer, Unsupported};
use psiv_frame::window::{WINDOW_LINE_ROM, WindowLine};
use psiv_frame::{Frame, HEIGHT, Rect, WIDTH};
use psiv_pack::png;
use psiv_runtime::{Activity, Button, Pad, RuntimeEvent, Session};
use serde_json::{Value, json};

#[expect(dead_code, reason = "shared sandbox test helpers")]
#[path = "support/sandbox.rs"]
mod sandbox;

const FULL: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);
const PLANET_LABEL_RECT: Rect = Rect::new(8, 8, 72, 24);

fn rgb(frame: &Frame) -> Rgb {
    Rgb {
        width: WIDTH,
        height: HEIGHT,
        pixels: frame.rgb().to_vec(),
    }
}

fn region(rect: Rect) -> Region {
    let at = |value: i32| usize::try_from(value).expect("inside the frame");
    Region {
        x: at(rect.x),
        y: at(rect.y),
        width: at(rect.width),
        height: at(rect.height),
    }
}

fn step_observed(
    session: &mut Session,
    animation: &mut FieldAnimation,
    scene: &mut SceneVisuals,
    pad: Pad,
) {
    animation.begin_tick(scene, Some(session.activity()));
    let frame = session.frame(pad);
    animation
        .observe(session, &frame)
        .expect("observed field stays active");
}

fn press_observed(
    session: &mut Session,
    animation: &mut FieldAnimation,
    scene: &mut SceneVisuals,
    button: Button,
) {
    step_observed(session, animation, scene, Pad::new(button));
    step_observed(session, animation, scene, Pad::NEUTRAL);
}

fn add_world_maps(pack: &Path) {
    let manifest_path = pack.join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    fs::create_dir_all(pack.join("travel")).unwrap();
    let palette: Vec<[u8; 3]> = (0..16u8)
        .map(|i| [i.wrapping_mul(16), (i & 7).wrapping_mul(32), 64])
        .collect();
    let mota_pixels: Vec<u8> = (0..256usize)
        .flat_map(|y| (0..256usize).map(move |x| ((x / 16 + y / 16) % 15 + 1) as u8))
        .collect();
    fs::write(
        pack.join("travel/world_map_motavia.png"),
        png::encode_indexed(256, 256, &mota_pixels, &palette, &[]).unwrap(),
    )
    .unwrap();
    let dezo_pixels: Vec<u8> = (0..128usize)
        .flat_map(|y| (0..256usize).map(move |x| ((x / 8 + 3 * (y / 8)) % 15 + 1) as u8))
        .collect();
    fs::write(
        pack.join("travel/world_map_dezolis.png"),
        png::encode_indexed(256, 128, &dezo_pixels, &palette, &[]).unwrap(),
    )
    .unwrap();
    let travel = json!({
        "format_version": 2,
        "kind": "field_travel",
        "rom_sha256": manifest["rom"]["sha256"],
        "towns": [],
        "dungeons": [],
        "entries": [],
        "messages": {
            "towns_label": "TOWNS",
            "teleported": "Warped.",
            "cannot_be_used": "Cannot use here.",
            "not_enough_tp": "No TP."
        },
        "world_maps": [
            {
                "world": 0,
                "name": "MOTAVIA",
                "png": "travel/world_map_motavia.png",
                "width": 256,
                "height": 256,
                "scroll_y": true,
                "initial_y": 0
            },
            {
                "world": 1,
                "name": "DEZOLIS",
                "png": "travel/world_map_dezolis.png",
                "width": 256,
                "height": 128,
                "scroll_y": false,
                "initial_y": -48
            }
        ]
    });
    let bytes = serde_json::to_vec(&travel).unwrap();
    manifest["travel"] = json!({
        "path": "travel/travel.json",
        "sha256": kit_oracle::sha256(&bytes)
    });
    fs::write(pack.join("travel/travel.json"), bytes).unwrap();
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
}

#[test]
fn observed_field_composes_world_map_motavia_and_dezolis_with_scroll_blink_cram_and_guards() {
    let scratch = sandbox::wrapping_sandbox("field-world-map", 12, 10, json!([]));
    add_world_maps(scratch.path());
    // Also add map 1 (Dezolis) by cloning map 0's record under id 1.
    let map0: Value =
        serde_json::from_slice(&fs::read(scratch.join("maps/000_SandboxWorld.json")).unwrap())
            .unwrap();
    let mut map1 = map0;
    map1["id"] = json!(1);
    map1["id_hex"] = json!("0x001");
    map1["symbol"] = json!("SandboxDezolis");
    fs::write(
        scratch.join("maps/001_SandboxDezolis.json"),
        serde_json::to_vec_pretty(&map1).unwrap(),
    )
    .unwrap();
    let manifest_path = scratch.join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    let maps = manifest["maps"].as_array_mut().unwrap();
    let mut entry1 = maps.last().unwrap().clone();
    entry1["id"] = json!(1);
    entry1["id_hex"] = json!("0x001");
    entry1["symbol"] = json!("SandboxDezolis");
    entry1["json"] = json!("maps/001_SandboxDezolis.json");
    maps.push(entry1);
    let count = maps.len();
    manifest["map_count"] = json!(count);
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let pack = PackOverlay::base(scratch.path());
    let data = GameData::load(scratch.path()).unwrap();
    let renderer = Renderer::load(&data, &pack).unwrap();

    // 1. Motavia (map 0, 256x256, 2D wrapping scroll + blinking marker).
    let mut session = sandbox::world_session(scratch.path(), 10, 12);
    let mut anim = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    anim.enter_field(&session);
    for _ in 0..20 {
        step_observed(&mut session, &mut anim, &mut scene, Pad::NEUTRAL);
    }

    let mut twin = sandbox::world_session(scratch.path(), 10, 12);
    let mut twin_anim = FieldAnimation::default();
    let mut twin_scene = SceneVisuals::default();
    twin_anim.enter_field(&twin);
    for _ in 0..20 {
        step_observed(&mut twin, &mut twin_anim, &mut twin_scene, Pad::NEUTRAL);
    }

    assert!(session.open_world_map());
    assert!(twin.open_world_map());
    assert_eq!(session.activity(), Activity::WorldMap);

    // Bare snapshot and field-layer paths refuse world map.
    assert_eq!(
        renderer.render(&session),
        Err(Unsupported::Mode("world map"))
    );
    assert_eq!(
        map_layer(&session, &pack),
        Err(Unsupported::Mode("world map"))
    );
    assert_eq!(
        field_layer(&session, &pack),
        Err(Unsupported::Mode("world map"))
    );
    assert_eq!(
        anim.sample(&session, None).field_layer(&pack),
        Err(Unsupported::Mode("world map"))
    );

    // Repeated draw control: identical frame, zero mutation.
    let before = (
        session.main_frame_count(),
        session.runtime().rng_seed(),
        session.world_map_view(),
    );
    let initial = renderer
        .render_field(&anim.sample(&session, None), &pack)
        .unwrap();
    assert_eq!(
        renderer
            .render_field(&anim.sample(&session, None), &pack)
            .unwrap(),
        initial
    );
    assert_eq!(
        (
            session.main_frame_count(),
            session.runtime().rng_seed(),
            session.world_map_view(),
        ),
        before
    );
    initial.covered(FULL).unwrap();

    // Wrapped horizontal marker twin at (266, 12) is visible outside PLANET_LABEL_RECT.
    assert_eq!(initial.pixel(266, 12), Some([242, 51, 51]));

    // Scroll left and up (wrapping past 0 -> 254 on both axes), advancing across blink off.
    for step in 0..18 {
        let pad = if step < 4 {
            Pad::new(Button::Left).with(Button::Up)
        } else {
            Pad::NEUTRAL
        };
        step_observed(&mut session, &mut anim, &mut scene, pad);
        step_observed(&mut twin, &mut twin_anim, &mut twin_scene, pad);
        if step < 4 {
            renderer
                .render_field(&anim.sample(&session, None), &pack)
                .unwrap()
                .covered(FULL)
                .unwrap();
        }
    }
    let view = session.world_map_view().unwrap();
    assert_eq!((view.scroll_x, view.scroll_y), (248, 248));
    assert!(!view.blink_on, "marker blinks off after 16 frames");

    // Skipped-draw control matches identically.
    let scrolled = renderer
        .render_field(&anim.sample(&session, None), &pack)
        .unwrap();
    let skipped = renderer
        .render_field(&twin_anim.sample(&twin, None), &pack)
        .unwrap();
    assert_eq!(scrolled, skipped);
    assert_ne!(
        scrolled, initial,
        "scrolling and blinking change map pixels"
    );
    assert_eq!(
        first_mismatch(&rgb(&initial), &rgb(&scrolled), region(PLANET_LABEL_RECT)).unwrap(),
        None,
        "planet label box must stay fixed during scroll"
    );

    // Negative perturbation: flip one pixel on the label box and locate it.
    let orig = scrolled.pixel(20, 18).unwrap();
    let flipped = [orig[0] ^ 0x80, orig[1], orig[2]];
    let mut perturbed = scrolled.clone();
    perturbed.put(20, 18, flipped);
    assert_eq!(
        first_mismatch(&rgb(&perturbed), &rgb(&scrolled), region(PLANET_LABEL_RECT)).unwrap(),
        Some(Mismatch {
            x: 20,
            y: 18,
            left: flipped,
            right: orig,
        })
    );

    // Poison flash during world map is refused.
    let mut poisoned = anim.clone();
    poisoned.event(session.runtime(), &RuntimeEvent::FieldPoisonFlash);
    assert!(matches!(
        renderer.render_field(&poisoned.sample(&session, None), &pack),
        Err(Unsupported::Overlay(_))
    ));

    // Dismissing with Cancel returns cleanly to the wrapping field.
    press_observed(&mut session, &mut anim, &mut scene, Button::Cancel);
    assert!(session.world_map_view().is_none());
    let closed_field = anim.sample(&session, None);
    let closed = renderer.render_field(&closed_field, &pack).unwrap();
    assert_eq!(closed.rgb(), closed_field.field_layer(&pack).unwrap().rgb());

    // 2. Dezolis (map 1, 256x128, scroll_y_enabled = false, letterboxed at y = -48).
    let mut dezo_game = GameState::new();
    dezo_game.set_party([Some(CharId(0)), None, None, None, None]);
    let mut dezo = Session::start(data)
        .from_save(RetailSave {
            snapshot: dezo_game.snapshot(),
            location: RetailLocation {
                world_index: 1,
                map_index_2: 1,
                map_index: 1,
                char_x: 32 * 16,
                char_y: 20 * 16,
            },
        })
        .unwrap();
    let mut dezo_anim = FieldAnimation::default();
    let mut dezo_scene = SceneVisuals::default();
    dezo_anim.enter_field(&dezo);
    for _ in 0..20 {
        step_observed(&mut dezo, &mut dezo_anim, &mut dezo_scene, Pad::NEUTRAL);
    }
    assert!(dezo.open_world_map());
    let dezo_0 = renderer
        .render_field(&dezo_anim.sample(&dezo, None), &pack)
        .unwrap();
    dezo_0.covered(FULL).unwrap();
    assert_eq!(dezo_0.pixel(200, 20), Some([0, 0, 0]));
    assert_eq!(dezo_0.pixel(200, 200), Some([0, 0, 0]));
    step_observed(
        &mut dezo,
        &mut dezo_anim,
        &mut dezo_scene,
        Pad::new(Button::Up),
    );
    step_observed(
        &mut dezo,
        &mut dezo_anim,
        &mut dezo_scene,
        Pad::new(Button::Down),
    );
    assert_eq!(dezo.world_map_view().unwrap().scroll_y, -48);
    step_observed(
        &mut dezo,
        &mut dezo_anim,
        &mut dezo_scene,
        Pad::new(Button::Right),
    );
    assert_eq!(dezo.world_map_view().unwrap().scroll_x, 2);
    let dezo_scrolled = renderer
        .render_field(&dezo_anim.sample(&dezo, None), &pack)
        .unwrap();
    assert_ne!(dezo_0, dezo_scrolled);

    // 3. Corrupt world map PNG is refused rather than silently falling back to black.
    fs::write(scratch.join("travel/world_map_dezolis.png"), b"not-a-png").unwrap();
    assert!(matches!(
        renderer.render_field(&dezo_anim.sample(&dezo, None), &pack),
        Err(Unsupported::Art(_))
    ));

    // 4. Live CRAM line 2 recolours the world map label box without touching map pixels.
    let lit = sandbox::wrapping_sandbox("field-world-map-live-cram", 12, 10, json!([]));
    add_world_maps(lit.path());
    let baked_words: [u16; 16] = std::array::from_fn(|i| {
        if i == 0 {
            0
        } else {
            (((i as u16) & 7) << 1) | ((((i as u16) >> 3) & 7) << 5) | 0x0400
        }
    });
    let baked_rgb = baked_words.map(cram_rgb);
    let mut fill_index = None;
    for rel in [
        "dialogue/window.png",
        "dialogue/font.png",
        "dialogue/arrow.png",
        "dialogue/menu_font.png",
        "dialogue/portraits/01_Guide.png",
        "dialogue/portraits/02_Scout.png",
    ] {
        let p = lit.join(rel);
        let bytes = fs::read(&p).unwrap();
        let decoded = png::decode(&bytes).unwrap();
        if rel == "dialogue/window.png" {
            fill_index = Some(usize::from(decoded.pixels[0]));
        }
        let trns: Vec<u8> = decoded
            .trns
            .iter()
            .enumerate()
            .filter_map(|(idx, &alpha)| (alpha == 0).then_some(idx as u8))
            .collect();
        fs::write(
            &p,
            png::encode_indexed(
                decoded.width as u32,
                decoded.height as u32,
                &decoded.pixels,
                &baked_rgb,
                &trns,
            )
            .unwrap(),
        )
        .unwrap();
    }
    let fill_index = fill_index.unwrap();
    let mut shadow = vec![0u16; 64];
    for (slot, word) in shadow.iter_mut().enumerate() {
        *word = (((slot as u16) & 7) << 1) | ((((slot as u16) >> 3) & 7) << 5);
    }
    let custom_fill_word = 0x00E4u16;
    shadow[32..48].copy_from_slice(&baked_words);
    shadow[32 + fill_index] = custom_fill_word;
    let map_path = lit.join("maps/000_SandboxWorld.json");
    let mut map_json: Value = serde_json::from_slice(&fs::read(&map_path).unwrap()).unwrap();
    map_json["map_update_palette"] = json!(shadow);
    fs::write(&map_path, serde_json::to_vec_pretty(&map_json).unwrap()).unwrap();
    let raw_hex: String = baked_words.iter().map(|w| format!("{w:04x}")).collect();
    let panels_path = lit.join("presentation/panels.json");
    let mut panels: Value = serde_json::from_slice(&fs::read(&panels_path).unwrap()).unwrap();
    panels["palettes"] = json!([{
        "rom_addr": format!("0x{WINDOW_LINE_ROM:06x}"),
        "words": baked_words.len(),
        "raw_hex": raw_hex,
    }]);
    fs::write(&panels_path, serde_json::to_vec_pretty(&panels).unwrap()).unwrap();

    let lit_pack = PackOverlay::base(lit.path());
    let lit_data = GameData::load(lit.path()).unwrap();
    let lit_renderer = Renderer::load(&lit_data, &lit_pack).unwrap();
    let mut lit_session = sandbox::world_session(lit.path(), 10, 12);
    let mut lit_anim = FieldAnimation::default();
    let mut lit_scene = SceneVisuals::default();
    lit_anim.enter_field(&lit_session);
    for _ in 0..120 {
        if lit_session.runtime().cram().words[..] == shadow[..] {
            break;
        }
        step_observed(
            &mut lit_session,
            &mut lit_anim,
            &mut lit_scene,
            Pad::NEUTRAL,
        );
    }
    assert!(lit_session.runtime().cram().live);
    assert!(lit_session.open_world_map());
    let lit_frame = lit_renderer
        .render_field(&lit_anim.sample(&lit_session, None), &lit_pack)
        .unwrap();
    let line = WindowLine::new(
        2,
        &lit_session.runtime().cram().words,
        true,
        &baked_words,
        None,
    )
    .unwrap();
    assert_eq!(
        line.recolor(cram_rgb(baked_words[fill_index])),
        cram_rgb(custom_fill_word)
    );
    assert!(
        (16..72).any(|x| lit_frame.pixel(x, 16) == Some(cram_rgb(custom_fill_word))),
        "world map label interior must use live CRAM line 2"
    );
}
