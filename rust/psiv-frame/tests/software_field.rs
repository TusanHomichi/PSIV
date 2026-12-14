//! The field layer's own contract against the committed MIT sandbox pack, so
//! it runs wherever the workspace builds (no ROM, no oracle frame):
//!
//! - a resting map object is its sheet's frame at its record's pixels, over
//!   the map; the party is withheld while the pad reaches the field, and
//!   drawn at rest while the camp owns it;
//! - lit, a sprite draws its indices on its sheet's CRAM line, under the
//!   map's priority overlay and over its base, and a sheet with no line is
//!   refused;
//! - an object a talk turned to another idle frame is withheld;
//! - drawing reads the session and changes nothing;
//! - a screen that replaces the field is refused.

use std::path::Path;

use psiv_data::color::cram_rgb;
use psiv_data::{GameData, PackOverlay};
use psiv_frame::animation::FieldAnimation;
use psiv_frame::field::{FieldObject, FieldSprite, field_layer, field_sprites};
use psiv_frame::map::map_layer;
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::{Renderer, Unsupported};
use psiv_frame::{HEIGHT, Layer, Rect, WIDTH};
use psiv_pack::png;
use psiv_runtime::{Button, Pad, Session};
use serde_json::{Value, json};

mod actors;
#[path = "support/sandbox.rs"]
mod sandbox;
mod vehicle;

use sandbox::{TOWN_JSON, field, lit_field, lit_sandbox, words, world_session, wrapping_sandbox};

/// A sheet strip as the pack stores it: width, indices, palette, and which
/// indices are transparent.
struct Strip {
    width: usize,
    index: Vec<u8>,
    palette: Vec<[u8; 3]>,
    transparent: Vec<u8>,
}

fn strip(pack: &Path, png_path: &str) -> Strip {
    let bytes = std::fs::read(pack.join(png_path)).expect("the strip");
    let image = png::decode(&bytes).expect("it decodes");
    assert_eq!(image.colour, 3, "it is indexed");
    Strip {
        width: image.width,
        palette: image.plte.as_chunks::<3>().0.to_vec(),
        transparent: (0u8..=255)
            .filter(|&index| image.trns.get(usize::from(index)) == Some(&0))
            .collect(),
        index: image.pixels,
    }
}

impl Strip {
    /// The index at (`dx`, `dy`) of frame `frame`, `frame_width` wide, or
    /// `None` where it is transparent.
    fn at(&self, frame: i32, frame_width: i32, (dx, dy): (i32, i32)) -> Option<u8> {
        let x = (frame * frame_width + dx) as usize;
        let index = self.index[dy as usize * self.width + x];
        (!self.transparent.contains(&index)).then_some(index)
    }
}

fn sprite(sprites: &[FieldSprite], object: FieldObject) -> &FieldSprite {
    sprites
        .iter()
        .find(|sprite| sprite.object == object)
        .unwrap_or_else(|| panic!("{object:?} is listed: {sprites:?}"))
}

/// Every pixel of `rect` on screen.
fn pixels(rect: Rect) -> impl Iterator<Item = (i32, i32)> {
    (rect.y..rect.y + rect.height)
        .flat_map(move |y| (rect.x..rect.x + rect.width).map(move |x| (x, y)))
        .filter(|&(x, y)| (0..WIDTH as i32).contains(&x) && (0..HEIGHT as i32).contains(&y))
}

/// `layer` shows `sprite`'s frame in its strip's own colours where it is
/// opaque, and `map` where it is not.
fn assert_drawn_unlit(layer: &Layer, map: &Layer, pack: &Path, sprite: &FieldSprite) {
    let data = GameData::load(pack).expect("the pack loads");
    let sheet = data.sheet(&sprite.sheet).expect("its sheet");
    let strip = strip(pack, &sheet.png);
    let frame = sprite.frame.expect("drawn");
    for (x, y) in pixels(sprite.rect) {
        let own = strip.at(
            frame,
            sprite.rect.width,
            (x - sprite.rect.x, y - sprite.rect.y),
        );
        let expected = own.map_or_else(
            || map.pixel(x as usize, y as usize),
            |index| Some(strip.palette[usize::from(index)]),
        );
        assert_eq!(layer.pixel(x as usize, y as usize), expected, "({x}, {y})");
    }
}

#[test]
fn a_resting_object_draws_at_its_record_and_the_party_waits_for_the_camp() {
    let pack = psiv_testkit::sandbox_pack();
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).expect("the pack loads");
    let record = data.map(psiv_data::MapId(0x010)).expect("the town").clone();
    let mut session = field(&pack);
    assert!(!session.runtime().cram().live, "the sandbox is unlit");
    let map = map_layer(&session, &overlay).expect("the map draws");

    let sprites = field_sprites(&session).expect("the sprites place");
    // The pad reaches the field, and the shell's walk flag reads it: the
    // leader's frame is not the session's to say.
    let leader = sprite(&sprites, FieldObject::Leader);
    assert_eq!(leader.frame, None);
    let layer = field_layer(&session, &overlay).expect("the field draws");
    assert!(
        layer.covered(leader.rect).is_err(),
        "the leader is withheld"
    );
    // Each guide stands at its record's pixels less its sheet's origin, in
    // its idle frame, the same at every tick.
    for (index, npc) in record.npcs.iter().enumerate() {
        let object = sprite(&sprites, FieldObject::Object(index));
        let sheet = data
            .sheet(&npc.sprite.as_ref().expect("drawn").sheet)
            .unwrap();
        assert_eq!(
            object.rect,
            Rect::new(
                npc.x_pixels as i32 - sheet.origin_x,
                npc.y_pixels as i32 - sheet.origin_y,
                sheet.frame_width as i32,
                sheet.frame_height as i32,
            )
        );
        assert_eq!(object.frame, Some(0), "idle_down's frame");
        layer
            .covered(object.rect)
            .expect("a drawn object is covered");
        assert_drawn_unlit(&layer, &map, &pack, object);
    }
    assert_eq!(
        sprites.len(),
        1 + record.npcs.len(),
        "the chest has no sprite"
    );
    // Away from every sprite the layer is the map's.
    for y in 0..HEIGHT as i32 {
        for x in 0..WIDTH as i32 {
            if sprites.iter().all(|sprite| {
                !(sprite.rect.x..sprite.rect.x + sprite.rect.width).contains(&x)
                    || !(sprite.rect.y..sprite.rect.y + sprite.rect.height).contains(&y)
            }) {
                assert_eq!(
                    layer.pixel(x as usize, y as usize),
                    map.pixel(x as usize, y as usize)
                );
            }
        }
    }

    // The camp owns the pad: the shell draws the party at rest.
    assert!(session.open_camp_menu(), "the camp opens on the field");
    session.frame(Pad::NEUTRAL);
    let renderer = Renderer::load(&data, &overlay).expect("the window art loads");
    assert_eq!(renderer.render(&session), Err(Unsupported::Mode("camp")));
    let sprites = field_sprites(&session).expect("the sprites place");
    let leader = sprite(&sprites, FieldObject::Leader);
    let state = session.runtime().state();
    let (cell, offset) = (state.cell(), state.render_offset_16ths());
    let sheet = data.party_sheet(0).expect("the hero's sheet");
    // One cell above the cell it stands on, less its sheet's origin.
    assert_eq!(
        (leader.rect.x, leader.rect.y),
        (
            i32::from(cell.x) * 16 + offset.0 - sheet.origin_x,
            (i32::from(cell.y) - 1) * 16 + offset.1 - sheet.origin_y,
        )
    );
    assert!(leader.frame.is_some(), "at rest");
    let layer = field_layer(&session, &overlay).expect("the field draws under the camp");
    layer.covered(leader.rect).expect("the leader is drawn");
    assert_drawn_unlit(&layer, &map, &pack, leader);
}

/// Presses `button` for `hold` frames, then releases it for `release`.
fn pulse(session: &mut Session, button: Button, hold: usize, release: usize) {
    for _ in 0..hold {
        session.frame(Pad::NEUTRAL.with(button));
    }
    for _ in 0..release {
        session.frame(Pad::NEUTRAL);
    }
}

/// Walks the leader to (`x`, `y`) with ordinary pad input, across then
/// down or up.
fn walk_to(session: &mut Session, x: u16, y: u16) {
    for _ in 0..600 {
        let cell = session.runtime().state().cell();
        let button = match (cell.x.cmp(&x), cell.y.cmp(&y)) {
            (std::cmp::Ordering::Less, _) => Button::Right,
            (std::cmp::Ordering::Greater, _) => Button::Left,
            (_, std::cmp::Ordering::Less) => Button::Down,
            (_, std::cmp::Ordering::Greater) => Button::Up,
            _ => return,
        };
        session.frame(Pad::NEUTRAL.with(button));
    }
    panic!("the leader never reached ({x}, {y})");
}

/// Faces `toward`, talks, and pages the dialogue closed.
fn talk(session: &mut Session, toward: Button) {
    pulse(session, toward, 2, 2);
    pulse(session, Button::Speak, 2, 4);
    assert!(session.runtime().dialogue_open(), "the guide talks");
    for _ in 0..240 {
        if !session.runtime().dialogue_open() {
            for _ in 0..4 {
                session.frame(Pad::NEUTRAL);
            }
            return;
        }
        pulse(session, Button::Speak, 2, 4);
    }
    panic!("the dialogue never closed");
}

/// A talk turns its object, and the shell keeps the turn on its node until
/// it rebuilds the map's nodes, which then show the record's idle again: an
/// object whose live facing's idle frame is not its record's is withheld,
/// and drawn again once a talk turns it back.
#[test]
fn an_object_a_talk_turned_is_withheld() {
    let pack = psiv_testkit::sandbox_pack();
    let overlay = PackOverlay::base(&pack);
    let mut session = field(&pack);
    // The guide at (12, 6) rests facing down, on idle_down's frame.
    let guide = FieldObject::Object(1);
    let other = FieldObject::Object(0);
    let frames = |session: &Session| {
        let sprites = field_sprites(session).expect("the sprites place");
        (sprite(&sprites, guide).frame, sprite(&sprites, other).frame)
    };
    assert_eq!(frames(&session), (Some(0), Some(0)));

    // From its left it turns left: idle_left is another frame.
    walk_to(&mut session, 11, 6);
    talk(&mut session, Button::Right);
    let facing = session.runtime().map().npcs()[1].facing;
    assert_eq!(facing, psiv_core::Direction::Left, "the talk turned it");
    assert_eq!(session.runtime().talk_facing(1), Some(facing));
    assert_eq!(frames(&session), (None, Some(0)), "only the turned guide");
    let sprites = field_sprites(&session).expect("the sprites place");
    let layer = field_layer(&session, &overlay).expect("the field draws");
    assert!(layer.covered(sprite(&sprites, guide).rect).is_err());
    layer
        .covered(sprite(&sprites, other).rect)
        .expect("the other guide is drawn");

    // From below it turns down again, to its record's frame.
    walk_to(&mut session, 11, 7);
    walk_to(&mut session, 12, 7);
    talk(&mut session, Button::Up);
    assert_eq!(frames(&session), (Some(0), Some(0)));
}

fn lit_with_sprites(
    label: &str,
    leader_line: Option<u8>,
    rows: (i32, i32),
) -> psiv_testkit::TempDir {
    let scratch = lit_sandbox(label, false);
    for (file, line) in [
        ("sprites/party.json", leader_line),
        ("sprites/npcs.json", Some(3)),
    ] {
        let path = scratch.join(file);
        let mut sheets: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for sheet in sheets["sheets"].as_array_mut().expect("sheets") {
            if let Some(line) = line {
                sheet["palette"] = json!({ "cram_line": line });
            }
        }
        std::fs::write(&path, serde_json::to_vec_pretty(&sheets).unwrap()).unwrap();
    }
    let over = "maps/010_SandboxTown_over.png";
    let pixels: Vec<u8> = (0..WIDTH * HEIGHT)
        .map(|at| {
            let y = (at / WIDTH) as i32;
            if (rows.0..rows.1).contains(&y) { 20 } else { 0 }
        })
        .collect();
    let palette: Vec<[u8; 3]> = (0..32u8).map(|index| [index, 0, 0]).collect();
    let file = png::encode_indexed(WIDTH as u32, HEIGHT as u32, &pixels, &palette, &[0])
        .expect("the overlay encodes");
    std::fs::write(scratch.join(over), file).unwrap();
    let path = scratch.join(TOWN_JSON);
    let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    record["png_over"] = json!(over);
    std::fs::write(&path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
    scratch
}

/// A lit field with the camp open, the party at rest.
fn lit_camp(pack: &Path) -> Session {
    let mut session = lit_field(pack);
    assert!(session.open_camp_menu(), "the camp opens on the field");
    session.frame(Pad::NEUTRAL);
    session
}

#[test]
fn a_lit_sprite_draws_its_line_between_the_base_and_the_priority_overlay() {
    // Where the leader stands with the camp open: the overlay crosses its
    // middle rows.
    let unlit = psiv_testkit::sandbox_pack();
    let leader = sprite(
        &field_sprites(&unlit_camp(&unlit)).expect("the sprites place"),
        FieldObject::Leader,
    )
    .clone();
    let middle = leader.rect.y + leader.rect.height / 2;
    let rows = (middle - 2, middle + 2);
    let scratch = lit_with_sprites("frame-lit-field", Some(2), rows);
    let pack = scratch.path();
    let session = lit_camp(pack);
    assert!(session.runtime().cram().live);
    let overlay = PackOverlay::base(pack);
    let layer = field_layer(&session, &overlay).expect("the lit field draws");
    let map = map_layer(&session, &overlay).expect("the map draws");
    let shadow = words();
    let data = GameData::load(pack).expect("the pack loads");
    let sprites = field_sprites(&session).expect("the sprites place");
    let mut hidden = 0;
    for (object, line) in [(FieldObject::Leader, 2), (FieldObject::Object(0), 3)] {
        let sprite = sprite(&sprites, object);
        let strip = strip(pack, &data.sheet(&sprite.sheet).expect("its sheet").png);
        let frame = sprite.frame.expect("drawn");
        layer.covered(sprite.rect).expect("drawn and covered");
        for (x, y) in pixels(sprite.rect) {
            let own = strip.at(
                frame,
                sprite.rect.width,
                (x - sprite.rect.x, y - sprite.rect.y),
            );
            let expected = if (rows.0..rows.1).contains(&y) {
                hidden += usize::from(own.is_some() && object == FieldObject::Leader);
                cram_rgb(shadow[20])
            } else if let Some(index) = own {
                cram_rgb(shadow[line * 16 + usize::from(index)])
            } else {
                map.pixel(x as usize, y as usize).expect("the base")
            };
            assert_eq!(
                layer.pixel(x as usize, y as usize),
                Some(expected),
                "({x}, {y})"
            );
        }
    }
    assert!(hidden > 0, "the overlay hides some of the leader");
    // Negative control: without its line the hero cannot draw lit.
    let unlined = lit_with_sprites("frame-lit-unlined", None, rows);
    assert!(matches!(
        field_layer(
            &lit_camp(unlined.path()),
            &PackOverlay::base(unlined.path())
        ),
        Err(Unsupported::Art(_))
    ));
}

/// The unlit sandbox with the camp open.
fn unlit_camp(pack: &Path) -> Session {
    let mut session = field(pack);
    assert!(session.open_camp_menu(), "the camp opens on the field");
    session.frame(Pad::NEUTRAL);
    session
}

/// What a draw could disturb: the clock, the RNG, the palette, the camera
/// and the party.
fn observed(session: &Session) -> impl PartialEq + std::fmt::Debug + use<> {
    let runtime = session.runtime();
    (
        session.main_frame_count(),
        runtime.rng_seed(),
        runtime.cram().clone(),
        runtime.camera().position(),
        runtime.members(),
        runtime.object_motions(),
    )
}

#[test]
fn drawing_the_field_changes_neither_the_layer_nor_the_session() {
    let pack = psiv_testkit::sandbox_pack();
    let overlay = PackOverlay::base(&pack);
    let mut drawn = field(&pack);
    let mut undrawn = field(&pack);
    for step in 0..40 {
        if step == 20 {
            assert!(drawn.open_camp_menu() && undrawn.open_camp_menu());
        }
        let before = observed(&drawn);
        let first = field_layer(&drawn, &overlay).expect("the field draws");
        let second = field_layer(&drawn, &overlay).expect("the field draws");
        assert_eq!(first, second, "the same session, the same layer");
        assert_eq!(field_sprites(&drawn), field_sprites(&drawn));
        assert_eq!(observed(&drawn), before, "a draw leaves the session alone");
        let pad = if step % 8 < 4 {
            Pad::NEUTRAL.with(Button::Right)
        } else {
            Pad::NEUTRAL
        };
        drawn.frame(pad);
        undrawn.frame(pad);
        assert_eq!(observed(&drawn), observed(&undrawn));
    }
}

#[test]
fn a_screen_that_replaces_the_field_is_refused() {
    let pack = psiv_testkit::sandbox_pack();
    let title = Session::start(GameData::load(&pack).expect("the pack loads"))
        .power_on()
        .expect("the sandbox powers on");
    assert_eq!(field_sprites(&title), Err(Unsupported::Mode("title")));
    assert_eq!(
        field_layer(&title, &PackOverlay::base(&pack)),
        Err(Unsupported::Mode("title"))
    );
}

#[test]
fn held_landing_keeps_the_stride_even_when_draws_are_skipped() {
    let pack = psiv_testkit::sandbox_pack();
    let overlay = PackOverlay::base(&pack);
    let mut session = field(&pack);
    let mut animation = FieldAnimation::default();
    animation.enter_field(&session);
    let mut skipped = animation.clone();
    let mut perturbed = animation.clone();
    let mut scene = SceneVisuals::default();
    let mut skipped_scene = SceneVisuals::default();
    let mut perturbed_scene = SceneVisuals::default();
    // Two eight-tick steps. Release during the second step, then turn.
    for tick in 1..=17 {
        let pad = match tick {
            1..=9 => Pad::new(Button::Right),
            17 => Pad::new(Button::Left),
            _ => Pad::NEUTRAL,
        };
        let activity = Some(session.activity());
        animation.begin_tick(&mut scene, activity);
        skipped.begin_tick(&mut skipped_scene, activity);
        perturbed.begin_tick(&mut perturbed_scene, activity);
        let frame = session.frame(pad);
        let before = observed(&session);
        let draw = animation.observe(&session, &frame).unwrap();
        let other = skipped.observe(&session, &frame).unwrap();
        // Negative control: omit just the held landing's StepCompleted.
        let missing = psiv_runtime::Frame {
            field_input: frame.field_input,
            ..Default::default()
        };
        let wrong = perturbed
            .observe(&session, if tick == 8 { &missing } else { &frame })
            .unwrap();
        let sprites = draw.field_sprites().unwrap();
        let leader = sprite(&sprites, FieldObject::Leader);
        let expected = match tick {
            9..=15 => 7,
            17 => 4,
            _ => 6,
        };
        assert_eq!(leader.frame, Some(expected), "tick {tick}");
        assert_eq!(
            sprite(&field_sprites(&session).unwrap(), FieldObject::Leader).frame,
            None
        );
        let layer = draw.field_layer(&overlay).unwrap();
        assert_eq!(draw.field_layer(&overlay).unwrap(), layer);
        assert_eq!(draw.field_sprites().unwrap(), sprites);
        assert_eq!(observed(&session), before);
        if tick == 9 {
            assert_eq!(other.field_layer(&overlay).unwrap(), layer);
            let mismatch = wrong.field_layer(&overlay).unwrap();
            assert_eq!(
                sprite(&wrong.field_sprites().unwrap(), FieldObject::Leader).frame,
                Some(6)
            );
            assert!(
                pixels(leader.rect).any(|(x, y)| layer.pixel(x as usize, y as usize)
                    != mismatch.pixel(x as usize, y as usize))
            );
            assert_drawn_unlit(
                &layer,
                &map_layer(&session, &overlay).unwrap(),
                &pack,
                leader,
            );
        }
        assert_eq!(animation, skipped);
        assert_eq!(animation.tick(), tick);
    }
}

#[test]
fn talk_history_survives_dialogue_until_the_map_nodes_are_rebuilt() {
    let pack = psiv_testkit::sandbox_pack();
    let mut session = field(&pack);
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    animation.enter_field(&session);
    let guide = FieldObject::Object(1);
    // Stand left of the second guide, face it, then open its dialogue.
    for tick in 1..=20 {
        let pad = match tick {
            1..=8 | 17 => Pad::new(Button::Right),
            9..=16 => Pad::new(Button::Up),
            18 => Pad::new(Button::Speak),
            _ => Pad::NEUTRAL,
        };
        animation.begin_tick(&mut scene, Some(session.activity()));
        let frame = session.frame(pad);
        let draw = animation.observe(&session, &frame).unwrap();
        if tick >= 18 {
            assert!(session.runtime().dialogue_open());
            assert_eq!(sprite(&draw.field_sprites().unwrap(), guide).frame, Some(4));
            assert_eq!(sprite(&field_sprites(&session).unwrap(), guide).frame, None);
        }
    }
    let runtime = session.runtime();
    assert!(!animation.event(
        runtime,
        &psiv_runtime::RuntimeEvent::NpcRestored { index: 1 }
    ));
    let unchanged = animation.sample(&session, None);
    assert_eq!(
        sprite(&unchanged.field_sprites().unwrap(), guide).frame,
        Some(4)
    );
    assert!(animation.event(runtime, &psiv_runtime::RuntimeEvent::MapRefreshed));
    let rebuilt = animation.sample(&session, None);
    assert_eq!(
        sprite(&rebuilt.field_sprites().unwrap(), guide).frame,
        Some(0)
    );
    assert_eq!(runtime.talk_facing(1), Some(psiv_core::Direction::Left));
    assert_eq!(animation.tick(), 20);
}

#[test]
fn a_doorway_rebuilds_the_cast_without_restarting_the_clock() {
    let pack = psiv_testkit::sandbox_pack();
    let mut session = field(&pack);
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    animation.enter_field(&session);
    assert_eq!(animation.objects().count(), 2);
    for tick in 1..=80 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        let frame = session.frame(Pad::new(Button::Up));
        let draw = animation.observe(&session, &frame).unwrap();
        if session.runtime().map_id().0 != 0x10 {
            let sprites = draw.field_sprites().unwrap();
            assert_eq!(sprites.len(), 2);
            assert_eq!(animation.tick(), tick);
            assert_eq!(animation.objects().count(), 1);
            assert!(animation.npc(1).is_none());
            return;
        }
    }
    panic!("the party never crossed the doorway");
}

#[test]
fn the_camp_owns_input_even_if_the_fixture_interrupts_a_step() {
    let pack = psiv_testkit::sandbox_pack();
    let mut session = field(&pack);
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    animation.enter_field(&session);
    for _ in 0..9 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        let frame = session.frame(Pad::new(Button::Right));
        animation.observe(&session, &frame).unwrap();
    }
    assert!(session.runtime().state().is_stepping());
    assert!(session.open_camp_menu());
    animation.begin_tick(&mut scene, Some(session.activity()));
    let frame = session.frame(Pad::NEUTRAL);
    assert!(frame.field_input.is_none());
    assert!(session.runtime().state().is_stepping());
    let draw = animation.observe(&session, &frame).unwrap();
    let sprites = draw.field_sprites().unwrap();
    assert_eq!(sprite(&sprites, FieldObject::Leader).frame, Some(6));
    assert_eq!(sprites, field_sprites(&session).unwrap());
    assert_eq!(animation.tick(), 10);
}

#[test]
fn a_scene_return_rebuilds_once_even_when_the_reload_precedes_the_end() {
    use psiv_core::{PresentationOp, SceneOp};
    use psiv_runtime::RuntimeEvent;

    let session = field(&psiv_testkit::sandbox_pack());
    let mut animation = FieldAnimation::default();
    animation.enter_field(&session);
    let reload = RuntimeEvent::ScenePresentation {
        op: SceneOp::Presentation(PresentationOp::FieldReload { setup: 1, fade: 0 }),
        panel_dialogue_mode: false,
    };
    let runtime = session.runtime();
    assert!(animation.event(runtime, &reload));
    assert!(!animation.event(runtime, &RuntimeEvent::SceneEnded));
    assert!(animation.event(runtime, &RuntimeEvent::SceneEnded));
}

#[test]
fn a_fault_retains_unknown_visibility_until_presentation_resets() {
    use psiv_core::{PresentationOp, SceneFault, SceneOp};
    use psiv_runtime::RuntimeEvent;

    let pack = psiv_testkit::sandbox_pack();
    let session = field(&pack);
    let runtime = session.runtime();
    let mut animation = FieldAnimation::default();
    animation.enter_field(&session);
    let fault = RuntimeEvent::SceneFaulted {
        fault: SceneFault::BadWrite,
    };
    let reload = RuntimeEvent::ScenePresentation {
        op: SceneOp::Presentation(PresentationOp::FieldReload { setup: 1, fade: 0 }),
        panel_dialogue_mode: false,
    };
    let check = |animation: &mut FieldAnimation| {
        let observed = animation.sample(&session, None);
        assert!(matches!(
            observed.field_sprites(),
            Err(Unsupported::Overlay(_))
        ));
        assert!(matches!(
            observed.field_layer(&PackOverlay::base(&pack)),
            Err(Unsupported::Overlay(_))
        ));
    };
    assert!(!animation.event(runtime, &fault));
    check(&mut animation);
    // Refreshing nodes alone leaves the party's scene hide in force.
    assert!(animation.event(runtime, &RuntimeEvent::MapRefreshed));
    check(&mut animation);
    assert!(animation.event(runtime, &reload));
    animation.sample(&session, None).field_sprites().unwrap();
    assert!(!animation.event(runtime, &fault));
    assert!(!animation.event(runtime, &RuntimeEvent::SceneEnded));
    check(&mut animation);
    assert!(animation.event(runtime, &RuntimeEvent::SceneEnded));
    animation.sample(&session, None).field_sprites().unwrap();
}

#[test]
fn opening_a_counter_does_not_replace_a_direct_talk_turn() {
    // The second guide can be reached directly from the left or across a
    // counter from below. Both paths turn the runtime facing. Only a direct
    // talk updates the shell's retained idle sequence.
    let pack = psiv_testkit::scratch_dir("field-counter");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), pack.path());
    let path = pack.join(TOWN_JSON);
    let mut map: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    map["collision"]["rows"][7][12] = json!(12);
    std::fs::write(path, serde_json::to_vec(&map).unwrap()).unwrap();
    let shops = json!({
        "counters":[{"id":0, "map_id":16, "x_cell":12, "y_cell":6,
                     "kind":"inn", "inn_index":0, "portrait":"guide"}],
        "inns":[{"index":0, "rate_per_character":1}],
        "inventories":[], "portraits":[]
    });
    std::fs::write(
        pack.join(psiv_data::SHOPS_FILE),
        serde_json::to_vec(&shops).unwrap(),
    )
    .unwrap();

    let mut session = field(&pack);
    let mut history = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    history.enter_field(&session);
    let mut tick = |session: &mut Session, pad| {
        history.begin_tick(&mut scene, Some(session.activity()));
        let frame = session.frame(pad);
        history.observe(session, &frame).unwrap();
        frame
    };
    for button in [Button::Right, Button::Up] {
        for _ in 0..8 {
            tick(&mut session, Pad::new(button));
        }
    }
    tick(&mut session, Pad::new(Button::Right));
    tick(&mut session, Pad::new(Button::Speak));
    assert!(session.runtime().dialogue_open());
    assert_eq!(
        session.runtime().talk_facing(1),
        Some(psiv_core::Direction::Left)
    );
    for _ in 0..120 {
        tick(&mut session, Pad::NEUTRAL);
        if !session.runtime().dialogue_open() {
            break;
        }
        tick(&mut session, Pad::new(Button::Speak));
    }
    assert!(!session.runtime().dialogue_open());
    for button in [Button::Down, Button::Down, Button::Right] {
        for _ in 0..8 {
            tick(&mut session, Pad::new(button));
        }
    }
    tick(&mut session, Pad::new(Button::Up));
    let frame = tick(&mut session, Pad::new(Button::Speak));
    assert!(matches!(
        frame.routed.as_slice(),
        [psiv_runtime::Routed::ShopOpened { counter: 0 }]
    ));
    use psiv_runtime::ShopPage;
    for page in [
        ShopPage::InnGreeting,
        ShopPage::InnConfirm,
        ShopPage::Farewell,
    ] {
        assert_eq!(session.shop_view().unwrap().page, page);
        tick(&mut session, Pad::NEUTRAL);
        tick(&mut session, Pad::new(Button::Cancel));
    }
    assert!(session.shop_view().is_none());
    assert_eq!(
        session.runtime().map().npcs()[1].facing,
        psiv_core::Direction::Down
    );
    let guide = FieldObject::Object(1);
    let observed = history.sample(&session, None).field_sprites().unwrap();
    assert_eq!(sprite(&observed, guide).frame, Some(4));
    assert_eq!(sprite(&field_sprites(&session).unwrap(), guide).frame, None);
}

fn world_guide(x_cell: u32, y_cell: u32, x_pixels: u32, y_pixels: u32) -> Value {
    json!([{
        "art_tile": 0,
        "dialogue_id": 0,
        "facing": { "id": 0, "name": "down" },
        "index": 0,
        "object_id": 56,
        "record_offset": "0x000000",
        "sprite": {
            "idle_sequence": "idle_down",
            "sheet": "Guide",
            "sheets": "sprites/npcs.json",
            "walk_sequence": "walk_down"
        },
        "sprite_reason": null,
        "symbol": "NPCType1",
        "x_cell": x_cell,
        "x_pixels": x_pixels,
        "y_cell": y_cell,
        "y_pixels": y_pixels
    }])
}

#[test]
fn wrapping_field_places_sprites_across_seams_and_refuses_unresolved_aliases_and_small_maps() {
    let scratch = wrapping_sandbox("frame-wrap-field", 12, 10, world_guide(23, 1, 368, 0));
    let pack = scratch.path();
    let overlay = PackOverlay::base(pack);
    let mut session = world_session(pack, 2, 2);
    // Open the camp so the leader is at rest alongside the static guide.
    assert!(session.open_camp_menu());
    session.frame(Pad::NEUTRAL);
    assert_eq!(session.runtime().camera().position(), (264, 248));

    let sprites = field_sprites(&session).expect("wrapping field sprites place");
    let leader = sprite(&sprites, FieldObject::Leader);
    let guide = sprite(&sprites, FieldObject::Object(0));
    // Leader anchor (32, 16) wraps to screen (152, 88) -> rect (144, 64, 16, 24),
    // straddling the vertical seam at screen y = 72 where the priority overlay starts.
    assert_eq!(leader.rect, Rect::new(144, 64, 16, 24));
    assert_eq!(leader.frame, Some(0));
    // Guide anchor (368, 0) wraps vertically to screen (104, 72) -> rect (96, 48, 16, 24).
    assert_eq!(guide.rect, Rect::new(96, 48, 16, 24));
    assert_eq!(guide.frame, Some(0));

    let map = map_layer(&session, &overlay).expect("wrapping map draws");
    let layer = field_layer(&session, &overlay).expect("wrapping field draws");
    layer
        .covered(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32))
        .expect("whole screen covered");
    assert_drawn_unlit(&layer, &map, pack, guide);

    let data = GameData::load(pack).expect("the pack loads");
    let hero_strip = strip(pack, &data.sheet(&leader.sheet).expect("hero sheet").png);
    let mut hidden_by_wrapped_overlay = 0;
    let mut drawn_over_base = 0;
    for (x, y) in pixels(leader.rect) {
        let own = hero_strip.at(0, leader.rect.width, (x - leader.rect.x, y - leader.rect.y));
        let expected = if (72..80).contains(&y) {
            hidden_by_wrapped_overlay += usize::from(own.is_some());
            Some([29, 0, 0])
        } else if let Some(index) = own {
            drawn_over_base += 1;
            Some(hero_strip.palette[usize::from(index)])
        } else {
            map.pixel(x as usize, y as usize)
        };
        assert_eq!(layer.pixel(x as usize, y as usize), expected, "({x}, {y})");
    }
    assert!(hidden_by_wrapped_overlay > 0);
    assert!(drawn_over_base > 0);

    // Negative control 1: a wrapping map smaller than 320x224 refuses sprites.
    let small = wrapping_sandbox("frame-wrap-field-small", 8, 6, json!([]));
    let small_session = world_session(small.path(), 2, 2);
    assert!(matches!(
        field_sprites(&small_session),
        Err(Unsupported::Sprite(ref msg)) if msg.contains("smaller than the screen")
    ));
    assert!(matches!(
        field_layer(&small_session, &PackOverlay::base(small.path())),
        Err(Unsupported::Sprite(ref msg)) if msg.contains("smaller than the screen")
    ));

    // Negative control 2: an object standing just behind a near-zero camera
    // across the seam (anchor x = 380 on a 384px torus, cam_x = 0) aliases
    // onto screen [0..4] outside Camera::sprite_pos's seam test and is refused.
    let alias = wrapping_sandbox(
        "frame-wrap-field-alias",
        12,
        10,
        world_guide(23, 8, 380, 112),
    );
    let mut alias_session = world_session(alias.path(), 10, 8);
    for _ in 0..4 {
        alias_session.frame(Pad::new(Button::Left));
    }
    assert_eq!(alias_session.runtime().camera().position(), (0, 24));
    assert!(matches!(
        field_sprites(&alias_session),
        Err(Unsupported::Sprite(ref msg)) if msg.contains("straddling the wrapping seam")
    ));
    assert!(matches!(
        field_layer(&alias_session, &PackOverlay::base(alias.path())),
        Err(Unsupported::Sprite(ref msg)) if msg.contains("straddling the wrapping seam")
    ));
}
