//! Observed field + camp menu integration tests on the committed MIT sandbox
//! pack (no ROM or oracle frame required, so hosted CI runs them):
//!
//! - opening camp via ordinary sandbox input, moving the cursor, opening
//!   STATUS with its mounted portrait, and closing camp;
//! - transparent gaps between camp windows preserve the underlying field and
//!   its off-map coverage gaps, while opaque windows establish coverage;
//! - bare-session `Renderer::render` still refuses camp;
//! - unsafe z-index 1000 layering (camp + poison flash, camp + dialogue),
//!   retained scene windows, and faulted scenes are refused;
//! - corrupted STATUS portraits are never silently masked;
//! - live CRAM line 2 recolours the camp window through `WindowLine::recolor`.

use psiv_compare::{Region, Rgb, first_mismatch};
use psiv_core::{PresentationOp, SceneFault, SceneOp};
use psiv_data::color::cram_rgb;
use psiv_data::{GameData, PackOverlay};
use psiv_frame::animation::{DebugCampReceiptPin, FieldAnimation};
use psiv_frame::field::{FieldObject, field_sprites};
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::{Renderer, Unsupported};
use psiv_frame::window::{WINDOW_LINE_ROM, WindowLine};
use psiv_frame::{Coverage, Frame, HEIGHT, Rect, WIDTH};
use psiv_runtime::{Button, CampPage, Pad, RuntimeEvent, Session};
use serde_json::{Value, json};

const FULL: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);
const GUIDE_FROM: (u16, u16) = (12, 7);

#[expect(dead_code, reason = "shared sandbox test helpers")]
#[path = "support/sandbox.rs"]
mod sandbox;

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

fn talking_sandbox(data: GameData) -> Session {
    let mut session = Session::start(data).field().expect("sandbox field boots");
    for _ in 0..600 {
        let cell = session.runtime().state().cell();
        let button = match (cell.x, cell.y) {
            (x, _) if x < GUIDE_FROM.0 => Button::Right,
            (x, _) if x > GUIDE_FROM.0 => Button::Left,
            (_, y) if y < GUIDE_FROM.1 => Button::Down,
            (_, y) if y > GUIDE_FROM.1 => Button::Up,
            _ => break,
        };
        session.frame(Pad::NEUTRAL.with(button));
    }
    for _ in 0..2 {
        session.frame(Pad::new(Button::Up));
    }
    for _ in 0..2 {
        session.frame(Pad::NEUTRAL);
    }
    for _ in 0..2 {
        session.frame(Pad::new(Button::Speak));
    }
    assert!(session.runtime().dialogue_open(), "the Guide talks");
    session
}

#[test]
fn observed_field_overlays_sandbox_camp_with_input_cursor_gaps_and_status_portrait() {
    let path = psiv_testkit::sandbox_pack();
    let pack = PackOverlay::base(&path);
    let data = GameData::load(&path).unwrap();
    let renderer = Renderer::load(&data, &pack).unwrap();
    let mut session = Session::start(data)
        .with_battles(psiv_data::BattleFiles::load(&path).unwrap())
        .field()
        .unwrap();
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    animation.enter_field(&session);
    // Clear the 18-tick GameStart wipe before testing unobscured camp over field.
    for _ in 0..20 {
        step_observed(&mut session, &mut animation, &mut scene, Pad::NEUTRAL);
    }
    assert!(animation.display.transition().is_none());

    // Open camp through ordinary sandbox input.
    press_observed(&mut session, &mut animation, &mut scene, Button::Camp);
    assert_eq!(
        session.camp_view().expect("camp opens").page,
        CampPage::Root
    );
    // Bare-session render keeps refusing camp.
    assert_eq!(renderer.render(&session), Err(Unsupported::Mode("camp")));

    let before_count = session.main_frame_count();
    let before_rng = session.runtime().rng_seed();
    let field = animation.sample(&session, None);
    let root = renderer.render_field(&field, &pack).unwrap();
    assert_eq!(renderer.render_field(&field, &pack).unwrap(), root);
    assert_eq!(session.main_frame_count(), before_count);
    assert_eq!(session.runtime().rng_seed(), before_rng);
    root.covered(FULL).unwrap();

    // Transparent gaps between camp windows show the exact underlying field layer.
    let base = field.field_layer(&pack).unwrap();
    let band = Rect::new(0, 136, 320, 48);
    let options = Rect::new(32, 16, 72, 120);
    let summary = Rect::new(208, 8, 96, 48);
    let money = Rect::new(24, 184, 104, 24);
    for y in band.y..band.y + band.height {
        for x in band.x..band.x + band.width {
            assert_eq!(
                root.pixel(x as usize, y as usize),
                base.pixel(x as usize, y as usize),
                "transparent gap ({x}, {y})"
            );
        }
    }
    for rect in [options, summary, money] {
        assert!(
            (rect.y..rect.y + rect.height).any(|y| (rect.x..rect.x + rect.width).any(|x| {
                root.pixel(x as usize, y as usize) != base.pixel(x as usize, y as usize)
            })),
            "camp window {rect} should overwrite the field"
        );
    }

    // Moving the cursor with ordinary input changes only the options window.
    press_observed(&mut session, &mut animation, &mut scene, Button::Down);
    assert_eq!(session.camp_view().unwrap().root_selection, 1);
    let moved = renderer
        .render_field(&animation.sample(&session, None), &pack)
        .unwrap();
    moved.covered(FULL).unwrap();
    let diff = first_mismatch(&rgb(&moved), &rgb(&root), region(FULL))
        .unwrap()
        .expect("cursor move changes options window");
    assert!(
        (options.x as usize..(options.x + options.width) as usize).contains(&diff.x)
            && (options.y as usize..(options.y + options.height) as usize).contains(&diff.y),
        "cursor diff {diff} left options window"
    );
    for unchanged in [summary, money, band] {
        assert_eq!(
            first_mismatch(&rgb(&moved), &rgb(&root), region(unchanged)).unwrap(),
            None,
            "{unchanged} should not change on cursor move"
        );
    }

    // Navigating to STATUS draws the mounted character status portrait.
    for button in [
        Button::Down,
        Button::Down,
        Button::Down,
        Button::Speak,
        Button::Speak,
    ] {
        press_observed(&mut session, &mut animation, &mut scene, button);
    }
    assert_eq!(session.camp_view().unwrap().page, CampPage::Status);
    let status = renderer
        .render_field(&animation.sample(&session, None), &pack)
        .unwrap();
    status.covered(FULL).unwrap();
    let portrait =
        psiv_frame::surface::Sheet::read_indexed(&pack, "battle/art/characters/hero_status.png")
            .unwrap();
    let pixels = portrait.rgba().as_chunks::<4>().0;
    for py in 0..80usize {
        for px in 0..80usize {
            let [r, g, b, a] = pixels[py * 80 + px];
            assert_eq!(a, 255);
            assert_eq!(status.pixel(24 + px, 16 + py), Some([r, g, b]));
        }
    }

    // Closing camp returns render_field to the bare field layer.
    for _ in 0..3 {
        press_observed(&mut session, &mut animation, &mut scene, Button::Cancel);
    }
    assert!(session.camp_view().is_none());
    let closed_field = animation.sample(&session, None);
    let closed = renderer.render_field(&closed_field, &pack).unwrap();
    assert_eq!(closed.rgb(), closed_field.field_layer(&pack).unwrap().rgb());
}

#[test]
fn camp_preserves_off_map_coverage_gaps_refuses_unsafe_layering_and_recolours_line_2() {
    let path = psiv_testkit::sandbox_pack();
    let pack = PackOverlay::base(&path);
    let data = GameData::load(&path).unwrap();
    let renderer = Renderer::load(&data, &pack).unwrap();

    // 1. Inside SandboxHall (192x160), off-map pixels outside camp stay
    //    uncovered while opaque camp windows over off-map pixels become covered.
    let mut session = Session::start(data).field().unwrap();
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    animation.enter_field(&session);
    for step in 1..=145 {
        let pad = if (20..=59).contains(&step) {
            Pad::new(Button::Up)
        } else {
            Pad::NEUTRAL
        };
        step_observed(&mut session, &mut animation, &mut scene, pad);
    }
    assert_eq!(session.runtime().map_id().0, 0x11);
    assert!(animation.display.transition().is_none());
    press_observed(&mut session, &mut animation, &mut scene, Button::Camp);
    let hall_camp = renderer
        .render_field(&animation.sample(&session, None), &pack)
        .unwrap();
    assert_eq!(
        hall_camp.covered(Rect::new(319, 223, 1, 1)),
        Err(Coverage::Uncovered { x: 319, y: 223 })
    );
    // Opaque summary window at (208, 8, 96, 48) sits completely past the
    // 192x160 hall edge, so the camp window itself establishes its coverage.
    hall_camp.covered(Rect::new(208, 8, 96, 48)).unwrap();

    // 2. Solid black field cover (z 600) stays below camp windows (z 1000).
    let mut fresh = Session::start(GameData::load(&path).unwrap())
        .field()
        .unwrap();
    let mut black_anim = FieldAnimation::default();
    black_anim.enter_field(&fresh);
    assert!(fresh.open_camp_menu());
    let over_black = renderer
        .render_field(&black_anim.sample(&fresh, None), &pack)
        .unwrap();
    over_black.covered(FULL).unwrap();
    assert_eq!(over_black.pixel(0, 0), Some([0, 0, 0]));
    assert!(over_black.rgb().iter().any(|&v| v != 0));

    // 3. Unsafe z-index 1000 / retained-scene combinations are refused.
    black_anim.event(fresh.runtime(), &RuntimeEvent::FieldPoisonFlash);
    assert!(matches!(
        renderer.render_field(&black_anim.sample(&fresh, None), &pack),
        Err(Unsupported::Overlay(_))
    ));
    let mut retained = FieldAnimation::default();
    retained.enter_field(&fresh);
    retained.display.clear();
    retained.event(
        fresh.runtime(),
        &RuntimeEvent::ScenePresentation {
            op: SceneOp::Presentation(PresentationOp::WindowCreate { render_mode: 0 }),
            panel_dialogue_mode: false,
        },
    );
    retained.event(fresh.runtime(), &RuntimeEvent::SceneEnded);
    assert!(matches!(
        renderer.render_field(&retained.sample(&fresh, None), &pack),
        Err(Unsupported::Overlay(_))
    ));
    let mut faulted = FieldAnimation::default();
    faulted.enter_field(&fresh);
    faulted.display.clear();
    faulted.event(
        fresh.runtime(),
        &RuntimeEvent::SceneFaulted {
            fault: SceneFault::BadWrite,
        },
    );
    assert!(matches!(
        renderer.render_field(&faulted.sample(&fresh, None), &pack),
        Err(Unsupported::Overlay(_))
    ));

    // Camp + dialogue open together share z-index 1000 and must be refused.
    let mut both = talking_sandbox(GameData::load(&path).unwrap());
    assert!(both.open_camp_menu());
    let mut both_anim = FieldAnimation::default();
    both_anim.enter_field(&both);
    both_anim.display.clear();
    assert!(matches!(
        renderer.render_field(&both_anim.sample(&both, None), &pack),
        Err(Unsupported::Overlay(_))
    ));

    // 4. Corrupted STATUS portrait is never silently masked when STATUS opens.
    let broken = psiv_testkit::scratch_dir("camp-broken-portrait");
    psiv_testkit::editable_copy(&path, broken.path());
    std::fs::write(
        broken.join("battle/art/characters/hero_status.png"),
        b"not-a-png",
    )
    .unwrap();
    let broken_pack = PackOverlay::base(broken.path());
    let broken_data = GameData::load(broken.path()).unwrap();
    let broken_renderer = Renderer::load(&broken_data, &broken_pack).unwrap();
    let mut broken_session = Session::start(broken_data)
        .with_battles(psiv_data::BattleFiles::load(broken.path()).unwrap())
        .field()
        .unwrap();
    let mut broken_anim = FieldAnimation::default();
    let mut broken_scene = SceneVisuals::default();
    broken_anim.enter_field(&broken_session);
    for _ in 0..20 {
        step_observed(
            &mut broken_session,
            &mut broken_anim,
            &mut broken_scene,
            Pad::NEUTRAL,
        );
    }
    press_observed(
        &mut broken_session,
        &mut broken_anim,
        &mut broken_scene,
        Button::Camp,
    );
    broken_renderer
        .render_field(&broken_anim.sample(&broken_session, None), &broken_pack)
        .unwrap();
    for button in [
        Button::Down,
        Button::Down,
        Button::Down,
        Button::Down,
        Button::Speak,
        Button::Speak,
    ] {
        press_observed(
            &mut broken_session,
            &mut broken_anim,
            &mut broken_scene,
            button,
        );
    }
    assert_eq!(broken_session.camp_view().unwrap().page, CampPage::Status);
    assert!(matches!(
        broken_renderer.render_field(&broken_anim.sample(&broken_session, None), &broken_pack),
        Err(Unsupported::Art(_))
    ));

    // 5. Live CRAM line 2 recolours the camp window through WindowLine::recolor.
    let lit = psiv_testkit::scratch_dir("camp-live-cram");
    psiv_testkit::editable_copy(&path, lit.path());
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
        let bytes = std::fs::read(&p).unwrap();
        let decoded = psiv_pack::png::decode(&bytes).unwrap();
        if rel == "dialogue/window.png" {
            fill_index = Some(usize::from(decoded.pixels[0]));
        }
        let trns: Vec<u8> = decoded
            .trns
            .iter()
            .enumerate()
            .filter_map(|(idx, &alpha)| (alpha == 0).then_some(idx as u8))
            .collect();
        let encoded = psiv_pack::png::encode_indexed(
            decoded.width as u32,
            decoded.height as u32,
            &decoded.pixels,
            &baked_rgb,
            &trns,
        )
        .unwrap();
        std::fs::write(&p, encoded).unwrap();
    }
    let fill_index = fill_index.expect("window.png decoded");
    let mut shadow = vec![0u16; 64];
    for (slot, word) in shadow.iter_mut().enumerate() {
        *word = (((slot as u16) & 7) << 1) | ((((slot as u16) >> 3) & 7) << 5);
    }
    let custom_fill_word = 0x00E4u16;
    shadow[32..48].copy_from_slice(&baked_words);
    shadow[32 + fill_index] = custom_fill_word;
    let map_path = lit.join("maps/010_SandboxTown.json");
    let mut map_json: Value = serde_json::from_slice(&std::fs::read(&map_path).unwrap()).unwrap();
    map_json["map_update_palette"] = json!(shadow);
    std::fs::write(&map_path, serde_json::to_vec_pretty(&map_json).unwrap()).unwrap();
    for (file, line) in [("sprites/party.json", 2u8), ("sprites/npcs.json", 3u8)] {
        let p = lit.join(file);
        let mut sheets: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        for sheet in sheets["sheets"].as_array_mut().unwrap() {
            sheet["palette"] = json!({ "cram_line": line });
        }
        std::fs::write(&p, serde_json::to_vec_pretty(&sheets).unwrap()).unwrap();
    }
    let raw_hex: String = baked_words.iter().map(|w| format!("{w:04x}")).collect();
    let panels_path = lit.join("presentation/panels.json");
    let mut panels: Value = serde_json::from_slice(&std::fs::read(&panels_path).unwrap()).unwrap();
    panels["palettes"] = json!([{
        "rom_addr": format!("0x{WINDOW_LINE_ROM:06x}"),
        "words": baked_words.len(),
        "raw_hex": raw_hex,
    }]);
    std::fs::write(&panels_path, serde_json::to_vec_pretty(&panels).unwrap()).unwrap();

    let lit_pack = PackOverlay::base(lit.path());
    let lit_data = GameData::load(lit.path()).unwrap();
    let lit_renderer = Renderer::load(&lit_data, &lit_pack).unwrap();
    let mut lit_session = Session::start(lit_data).field().unwrap();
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
    assert_eq!(lit_session.runtime().cram().words[..], shadow[..]);
    press_observed(
        &mut lit_session,
        &mut lit_anim,
        &mut lit_scene,
        Button::Camp,
    );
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
    assert_ne!(
        cram_rgb(custom_fill_word),
        cram_rgb(baked_words[fill_index])
    );
    // Interior fill cell of the meseta window (cell (4, 24) -> pixel (36, 196))
    // must show the live CRAM line-2 colour rather than the baked fill.
    assert_eq!(lit_frame.pixel(36, 196), Some(cram_rgb(custom_fill_word)));
}

#[test]
fn camp_overlays_wrapping_field_and_receipt_pin_is_inert_outside_camp() {
    let scratch = sandbox::wrapping_sandbox("camp-wrapping-field", 12, 10, json!([]));
    let pack = PackOverlay::base(scratch.path());
    let data = GameData::load(scratch.path()).unwrap();
    let renderer = Renderer::load(&data, &pack).unwrap();
    let mut session = sandbox::world_session(scratch.path(), 2, 2);
    let mut anim = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    anim.enter_field(&session);
    anim.display.clear();

    // Outside camp, opting into the debug receipt pin must not alter sprites or pixels.
    let (plain_sprites, plain_frame) = {
        let plain = anim.sample(&session, None);
        (
            plain.field_sprites().unwrap(),
            renderer.render_field(&plain, &pack).unwrap(),
        )
    };
    let pinned_out = anim
        .sample(&session, None)
        .with_debug_camp_receipt(DebugCampReceiptPin::tape_22());
    assert_eq!(plain_sprites, pinned_out.field_sprites().unwrap());
    assert_eq!(
        plain_frame,
        renderer.render_field(&pinned_out, &pack).unwrap()
    );

    // Opening camp over the wrapping world keeps full 320x224 coverage.
    assert!(session.open_camp_menu());
    step_observed(&mut session, &mut anim, &mut scene, Pad::NEUTRAL);
    let open = renderer
        .render_field(&anim.sample(&session, None), &pack)
        .expect("camp over wrapping field renders");
    open.covered(FULL)
        .expect("wrapping field under camp covers all 320x224 pixels");
    let before_cursor = open.clone();
    press_observed(&mut session, &mut anim, &mut scene, Button::Down);
    let moved = renderer
        .render_field(&anim.sample(&session, None), &pack)
        .unwrap();
    moved.covered(FULL).expect("moved cursor still covers");
    assert_ne!(before_cursor, moved, "cursor movement changes camp pixels");
}

#[test]
fn camp_freezes_the_mouse_mapping_even_if_the_sheet_uses_different_durations() {
    let dir = psiv_testkit::scratch_dir("camp-mouse-phase");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), dir.path());
    let path = dir.join(sandbox::TOWN_JSON);
    let mut town: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    town["npcs"][0]["symbol"] = json!("Mouse");
    town["npcs"][0]["object_id"] = json!(0x16c);
    town["npcs"][0]["interactable"] = json!(false);
    town["npcs"].as_array_mut().unwrap().truncate(1);
    std::fs::write(&path, serde_json::to_vec(&town).unwrap()).unwrap();

    let pack = PackOverlay::base(dir.path());
    let data = GameData::load(dir.path()).unwrap();
    let renderer = Renderer::load(&data, &pack).unwrap();
    let mut session = Session::start(data)
        .with_battles(psiv_data::BattleFiles::load(dir.path()).unwrap())
        .field()
        .unwrap();
    let mut anim = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    anim.enter_field(&session);
    anim.display.clear();
    // Five successive movement passes advance the initial $11 = 4 to
    // mapping 1, independently of the sandbox guide's walk durations.
    for _ in 0..5 {
        step_observed(&mut session, &mut anim, &mut scene, Pad::NEUTRAL);
    }
    let before = session.runtime().object_motions()[0];
    assert!(before.stepping);
    let expected = match before.facing {
        psiv_core::Direction::Down => 1,
        psiv_core::Direction::Up => 3,
        psiv_core::Direction::Left => 5,
        psiv_core::Direction::Right => 7,
    };
    press_observed(&mut session, &mut anim, &mut scene, Button::Camp);
    assert!(session.camp_view().is_some());
    for elapsed in 0..=24 {
        let field = anim.sample(&session, None);
        let sprite = field
            .field_sprites()
            .unwrap()
            .into_iter()
            .find(|s| s.object == FieldObject::Object(0))
            .unwrap();
        assert_eq!(sprite.frame, Some(expected), "camp tick {elapsed}");
        assert_eq!(before.mapping, Some(1));
        assert_eq!(session.runtime().object_motions()[0], before);
        renderer
            .render_field(&field, &pack)
            .unwrap()
            .covered(FULL)
            .unwrap();
        step_observed(&mut session, &mut anim, &mut scene, Pad::NEUTRAL);
    }
}

#[test]
fn ordinary_camp_retains_tracked_wanderer_phase_and_fails_closed_without_phase_or_art() {
    let wander_dir = psiv_testkit::scratch_dir("camp-wanderer-phase");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), wander_dir.path());
    let npcs_path = wander_dir.join("sprites/npcs.json");
    let mut npcs_json: Value = serde_json::from_slice(&std::fs::read(&npcs_path).unwrap()).unwrap();
    // Give Guide 4-frame walk sequences matching retail NPCType2's 4-entry table.
    let guide_seqs = npcs_json["sheets"][0]["sequences"].as_object_mut().unwrap();
    for (name, frames) in [
        (
            "walk_down",
            json!([{"index": 0, "duration_ticks": 8}, {"index": 1, "duration_ticks": 8}, {"index": 0, "duration_ticks": 8}, {"index": 1, "duration_ticks": 8}]),
        ),
        (
            "walk_up",
            json!([{"index": 2, "duration_ticks": 8}, {"index": 3, "duration_ticks": 8}, {"index": 2, "duration_ticks": 8}, {"index": 3, "duration_ticks": 8}]),
        ),
        (
            "walk_left",
            json!([{"index": 4, "duration_ticks": 8}, {"index": 5, "duration_ticks": 8}, {"index": 4, "duration_ticks": 8}, {"index": 5, "duration_ticks": 8}]),
        ),
        (
            "walk_right",
            json!([{"index": 6, "duration_ticks": 8}, {"index": 7, "duration_ticks": 8}, {"index": 6, "duration_ticks": 8}, {"index": 7, "duration_ticks": 8}]),
        ),
    ] {
        guide_seqs.insert(name.to_owned(), json!({ "frames": frames, "loop": true }));
    }
    std::fs::write(&npcs_path, serde_json::to_vec_pretty(&npcs_json).unwrap()).unwrap();

    let town_path = wander_dir.join(sandbox::TOWN_JSON);
    let mut town: Value = serde_json::from_slice(&std::fs::read(&town_path).unwrap()).unwrap();
    town["npcs"][0]["symbol"] = json!("NPCType2");
    town["npcs"][0]["object_id"] = json!(0x3C);
    town["npcs"][1]["symbol"] = json!("NPCType5");
    town["npcs"][1]["object_id"] = json!(0x48);
    let bespoke_npc = town["npcs"][1].clone();
    town["npcs"].as_array_mut().unwrap().truncate(1);
    std::fs::write(&town_path, serde_json::to_vec_pretty(&town).unwrap()).unwrap();

    let w_pack = PackOverlay::base(wander_dir.path());
    let w_data = GameData::load(wander_dir.path()).unwrap();
    let w_renderer = Renderer::load(&w_data, &w_pack).unwrap();
    let mut w_session = Session::start(w_data)
        .with_battles(psiv_data::BattleFiles::load(wander_dir.path()).unwrap())
        .field()
        .unwrap();
    let mut w_anim = FieldAnimation::default();
    let mut w_scene = SceneVisuals::default();
    w_anim.enter_field(&w_session);
    w_anim.display.clear();

    // Advance ordinary field ticks until slot 0 is mid-step on mapping index 1.
    let mut hit_mapping_1 = false;
    for _ in 0..400 {
        step_observed(&mut w_session, &mut w_anim, &mut w_scene, Pad::NEUTRAL);
        if w_session
            .runtime()
            .object_motions()
            .iter()
            .any(|m| m.npc_index == 0 && m.stepping && m.mapping == Some(1))
        {
            hit_mapping_1 = true;
            break;
        }
    }
    assert!(
        hit_mapping_1,
        "NPCType2 wanderer reaches mid-step mapping 1"
    );

    let pre_camp_motion = w_session
        .runtime()
        .object_motions()
        .into_iter()
        .find(|m| m.npc_index == 0)
        .unwrap();
    let expected_frame = match pre_camp_motion.facing {
        psiv_core::Direction::Down => 1,
        psiv_core::Direction::Up => 3,
        psiv_core::Direction::Left => 5,
        psiv_core::Direction::Right => 7,
    };

    // Open camp through ordinary input and hold for 40 presentation ticks.
    press_observed(&mut w_session, &mut w_anim, &mut w_scene, Button::Camp);
    assert!(w_session.camp_view().is_some());
    let first_camp = w_renderer
        .render_field(&w_anim.sample(&w_session, None), &w_pack)
        .expect("ordinary observed camp with mid-step wanderer renders");
    first_camp
        .covered(FULL)
        .expect("mid-step wanderer stays fully covered under camp");
    let camp_sprite = w_anim
        .sample(&w_session, None)
        .field_sprites()
        .unwrap()
        .into_iter()
        .find(|s| s.object == FieldObject::Object(0))
        .unwrap();
    assert_eq!(camp_sprite.frame, Some(expected_frame));

    // Bare snapshot without observed history still withholds the wanderer.
    let snap_sprite = field_sprites(&w_session)
        .unwrap()
        .into_iter()
        .find(|s| s.object == FieldObject::Object(0))
        .unwrap();
    assert_eq!(
        snap_sprite.frame, None,
        "snapshot without observed history must stay fail-closed"
    );

    // Presentation ticks advance under camp, but the wanderer's frozen frame does not drift.
    for _ in 0..40 {
        step_observed(&mut w_session, &mut w_anim, &mut w_scene, Pad::NEUTRAL);
    }
    let later_camp = w_renderer
        .render_field(&w_anim.sample(&w_session, None), &w_pack)
        .unwrap();
    assert_eq!(
        later_camp, first_camp,
        "wanderer stays frozen across 40 camp ticks"
    );

    // Closing camp resumes stepping and advances FieldObj_Animate2 to mapping 2.
    press_observed(&mut w_session, &mut w_anim, &mut w_scene, Button::Cancel);
    assert!(w_session.camp_view().is_none());
    let mut advanced_after_camp = false;
    for _ in 0..16 {
        step_observed(&mut w_session, &mut w_anim, &mut w_scene, Pad::NEUTRAL);
        if w_session
            .runtime()
            .object_motions()
            .iter()
            .any(|m| m.npc_index == 0 && m.mapping == Some(2))
        {
            advanced_after_camp = true;
            break;
        }
    }
    assert!(
        advanced_after_camp,
        "wanderer resumes FieldObj_Animate2 progression after camp closes"
    );

    // Negative control 1: bespoke NPCType5 (`mapping == None`) still fails closed under camp.
    let bespoke_dir = psiv_testkit::scratch_dir("camp-untracked-bespoke");
    psiv_testkit::editable_copy(wander_dir.path(), bespoke_dir.path());
    let b_town_path = bespoke_dir.join(sandbox::TOWN_JSON);
    let mut b_town: Value = serde_json::from_slice(&std::fs::read(&b_town_path).unwrap()).unwrap();
    b_town["npcs"] = json!([bespoke_npc]);
    std::fs::write(&b_town_path, serde_json::to_vec_pretty(&b_town).unwrap()).unwrap();
    let b_pack = PackOverlay::base(bespoke_dir.path());
    let b_data = GameData::load(bespoke_dir.path()).unwrap();
    let b_renderer = Renderer::load(&b_data, &b_pack).unwrap();
    let mut b_session = Session::start(b_data)
        .with_battles(psiv_data::BattleFiles::load(bespoke_dir.path()).unwrap())
        .field()
        .unwrap();
    let mut b_anim = FieldAnimation::default();
    let mut b_scene = SceneVisuals::default();
    b_anim.enter_field(&b_session);
    b_anim.display.clear();
    step_observed(&mut b_session, &mut b_anim, &mut b_scene, Pad::NEUTRAL);
    assert_eq!(
        b_session.runtime().object_motions()[0].mapping,
        None,
        "NPCType5 reports motion without tracked FieldObj_Animate2 mapping"
    );
    press_observed(&mut b_session, &mut b_anim, &mut b_scene, Button::Camp);
    let b_field = b_anim.sample(&b_session, None);
    let b_sprite = b_field
        .field_sprites()
        .unwrap()
        .into_iter()
        .find(|s| s.object == FieldObject::Object(0))
        .unwrap();
    assert_eq!(
        b_sprite.frame, None,
        "routine-driven NPC without tracked mapping must fail closed under camp"
    );
    let b_frame = b_renderer.render_field(&b_field, &b_pack).unwrap();
    assert!(
        b_frame.covered(FULL).is_err(),
        "untracked bespoke actor leaves uncovered pixels under camp"
    );

    // Negative control 2: wanderer whose sheet lacks mapping 1 fails closed in
    // BOTH software rendering (`Unsupported::Art`) and `NpcPlayback::try_frame`.
    let short_dir = psiv_testkit::scratch_dir("camp-short-wander-sheet");
    psiv_testkit::editable_copy(wander_dir.path(), short_dir.path());
    let s_npcs_path = short_dir.join("sprites/npcs.json");
    let mut s_npcs: Value = serde_json::from_slice(&std::fs::read(&s_npcs_path).unwrap()).unwrap();
    let s_seqs = s_npcs["sheets"][0]["sequences"].as_object_mut().unwrap();
    for name in ["walk_down", "walk_up", "walk_left", "walk_right"] {
        s_seqs.insert(
            name.to_owned(),
            json!({ "frames": [{"index": 0, "duration_ticks": 8}], "loop": true }),
        );
    }
    std::fs::write(&s_npcs_path, serde_json::to_vec_pretty(&s_npcs).unwrap()).unwrap();
    let s_data = GameData::load(short_dir.path()).unwrap();
    let s_sheet = s_data.sheet("Guide").unwrap().clone();
    let mut s_session = Session::start(s_data).field().unwrap();
    let mut s_anim = FieldAnimation::default();
    let mut s_scene = SceneVisuals::default();
    s_anim.enter_field(&s_session);
    s_anim.display.clear();
    for _ in 0..400 {
        step_observed(&mut s_session, &mut s_anim, &mut s_scene, Pad::NEUTRAL);
        if s_session
            .runtime()
            .object_motions()
            .iter()
            .any(|m| m.npc_index == 0 && m.mapping == Some(1))
        {
            break;
        }
    }
    assert!(matches!(
        s_anim.sample(&s_session, None).field_sprites(),
        Err(Unsupported::Art(msg)) if msg.contains("mapping 1")
    ));
    let sequences = psiv_frame::sprites::sheet_sequences(&s_sheet);
    assert_eq!(
        s_anim.npc(0).unwrap().try_frame(&sequences, None),
        None,
        "Godot's NpcPlayback::try_frame also fails closed on missing tracked mapping"
    );
}
