//! The field layer's oracle check (#886): the field's sprites between the
//! map's base and its priority overlay under certify's `camp-root` pair,
//! drawn from the native session's state and the pack's art, against the
//! hash-pinned oracle frame.
//!
//! The session places every field sprite ([`field_sprites`]); the oracle's
//! own VDP state at the frame then says which sprite-table entry stands at
//! each one's rectangle, that each is below the planes' priority tiles, on
//! the CRAM line the native sheet names, and that nothing but the field's
//! planes and that sprite reaches the rectangle. Only then are pixels
//! compared. The leader and one map object are drawn and must match at
//! `rmse=0`; a wandering object, whose animation phase the runtime does not
//! keep, is withheld, and only the priority tiles over it are compared.
//!
//! Nothing here reads a Godot capture or takes pixels from the oracle as
//! input (`support/camp_root.rs`).

use psiv_compare::{Rgb, first_mismatch, region_rmse};
use psiv_core::{Cell, CharId, Direction, Flag, Leash, RetailLocation, RetailSave, WanderState};
use psiv_data::{BattleFiles, GameData, PackOverlay};
use psiv_frame::animation::{AnimatedField, DebugCampReceiptPin, FieldAnimation};
use psiv_frame::camp::{CampChrome, CampMenu};
use psiv_frame::field::{
    FieldCanvas, FieldObject, FieldSprite, FieldViewport, SpriteStrips, compose, field_layer,
    field_sprites,
};
use psiv_frame::map::{MapPictures, map_layer};
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::{Renderer, Unsupported};
use psiv_frame::surface::{Sheet, Surface};
use psiv_frame::window::rasterize;
use psiv_frame::{Frame, HEIGHT, Layer, Rect, WIDTH};
use psiv_runtime::{Button, Pad, Session};

#[path = "support/camp_root.rs"]
mod camp_root;

use camp_root::{
    BAND, CAMERA, MAP, NATIVE_MAIN_FRAME_COUNT, ORACLE_FRAME, ORACLE_SHA256, SCREEN, VDP_SHA256,
    VDP_STATE, Vdp, observed_at_shot, pinned, region, rgb, session_at_shot,
};

/// The part of `rect` on screen, if any.
fn on_screen(rect: Rect) -> Option<Rect> {
    let (x0, y0) = (rect.x.max(0), rect.y.max(0));
    let (x1, y1) = (
        (rect.x + rect.width).min(WIDTH as i32),
        (rect.y + rect.height).min(HEIGHT as i32),
    );
    (x0 < x1 && y0 < y1).then(|| Rect::new(x0, y0, x1 - x0, y1 - y0))
}

/// The pixels of `rect` where `left` and `right` differ.
fn differing(left: &Layer, right: &Layer, rect: Rect) -> usize {
    pixels(rect)
        .filter(|&(x, y)| left.pixel(x, y) != right.pixel(x, y))
        .count()
}

fn pixels(rect: Rect) -> impl Iterator<Item = (usize, usize)> {
    let (x0, y0) = (rect.x as usize, rect.y as usize);
    (y0..y0 + rect.height as usize)
        .flat_map(move |y| (x0..x0 + rect.width as usize).map(move |x| (x, y)))
}

/// One field sprite on screen and the oracle sprite-table entry at its
/// rectangle.
struct Shown<'a> {
    sprite: &'a FieldSprite,
    visible: Rect,
    link: usize,
    line: u8,
}

#[test]
fn the_field_layer_matches_the_oracle_s_sprites_and_planes() {
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        return;
    };
    let (Some(frame), Some(vdp)) = (
        pinned(ORACLE_FRAME, ORACLE_SHA256),
        pinned(VDP_STATE, VDP_SHA256),
    ) else {
        return;
    };
    let oracle = camp_root::oracle_frame(&frame);
    let vdp = Vdp::parse(&vdp);
    let data = GameData::load(&pack).expect("the pack loads");
    let overlay = PackOverlay::base(&pack);
    let set = data.dialogue().expect("the window descriptions");
    let strip = Sheet::read_indexed(&overlay, &set.window.png).expect("the mounted window strip");
    let font = Sheet::read_indexed(&overlay, "dialogue/menu_font.png").expect("the menu font");
    let chrome = CampChrome::new(&strip, font, &set).expect("the window art");
    let session = session_at_shot(data, &overlay);
    check_camp(session.camp_view().expect("camp root"), &chrome, &oracle);
    let runtime = session.runtime();
    assert_eq!(session.main_frame_count(), NATIVE_MAIN_FRAME_COUNT);
    assert_eq!(runtime.map_id().0, MAP);
    assert_eq!(runtime.camera().position(), CAMERA);
    assert!(session.camp_view().is_some(), "the camp owns the input");

    // Every field sprite on screen stands where an oracle sprite does.
    let sprites = field_sprites(&session).expect("the field's sprites place");
    let table = vdp.sprites().expect("the sprite links end");
    let shown: Vec<Shown<'_>> = sprites
        .iter()
        .filter_map(|sprite| {
            let visible = on_screen(sprite.rect)?;
            let entry = table
                .iter()
                .find(|entry| entry.rect == sprite.rect)
                .unwrap_or_else(|| panic!("no oracle sprite at {sprite:?}"));
            let line = runtime
                .data()
                .sheet(&sprite.sheet)
                .and_then(psiv_data::Sheet::cram_line)
                .expect("a field sheet names its CRAM line");
            Some(Shown {
                sprite,
                visible,
                link: entry.link,
                line,
            })
        })
        .collect();
    let objects = |drawn: bool| -> Vec<FieldObject> {
        shown
            .iter()
            .filter(|shown| shown.sprite.frame.is_some() == drawn)
            .map(|shown| shown.sprite.object)
            .collect()
    };
    // The leader, at rest while the camp owns the pad, and the static
    // object in slot 7 are drawn; the wanderer in slot 0 is withheld.
    assert_eq!(objects(true), [FieldObject::Leader, FieldObject::Object(7)]);
    assert_eq!(objects(false), [FieldObject::Object(0)]);
    let mut links: Vec<usize> = shown.iter().map(|shown| shown.link).collect();
    links.sort_unstable();
    links.dedup();
    assert_eq!(links.len(), shown.len(), "one oracle sprite each");

    let layer = field_layer(&session, &overlay).expect("the field layer draws");
    let compare = |layer: &Layer, rect: Rect| {
        first_mismatch(&rgb(layer), &oracle, region(rect)).expect("comparable")
    };
    for shown in shown.iter().filter(|shown| shown.sprite.frame.is_some()) {
        let rect = shown.visible;
        vdp.field_only(rect, CAMERA, &[(shown.link, shown.line)])
            .unwrap_or_else(|why| panic!("{:?}: {why}", shown.sprite.object));
        layer
            .covered(rect)
            .expect("a drawn sprite's rectangle is covered");
        let error = region_rmse(&rgb(&layer), &oracle, region(rect)).expect("comparable");
        assert_eq!(
            compare(&layer, rect),
            None,
            "{:?} at {rect}: rmse={error:.6}",
            shown.sprite.object
        );
        assert_eq!(error, 0.0);
    }
    // Over the withheld object only the priority overlay's opaque pixels
    // are known, and they are the oracle's.
    let mut known = 0;
    for shown in shown.iter().filter(|shown| shown.sprite.frame.is_none()) {
        let rect = shown.visible;
        vdp.field_only(rect, CAMERA, &[(shown.link, shown.line)])
            .unwrap_or_else(|why| panic!("{:?}: {why}", shown.sprite.object));
        assert!(
            layer.covered(rect).is_err(),
            "a withheld sprite is not drawn"
        );
        assert!(
            layer.covered(SCREEN).is_err(),
            "so the layer is not the screen"
        );
        for (x, y) in pixels(rect) {
            if layer.covered(Rect::new(x as i32, y as i32, 1, 1)).is_ok() {
                known += 1;
                assert_eq!(layer.pixel(x, y), oracle_pixel(&oracle, x, y), "({x}, {y})");
            }
        }
    }
    // Where no sprite is, the field layer is the map layer's band.
    assert_eq!(compare(&layer, BAND), None, "band {BAND}");

    // The layering is not vacuous in the leader's rectangle, and the check
    // tells a wrong composition from the right one.
    let leader = shown
        .iter()
        .find(|shown| shown.sprite.object == FieldObject::Leader)
        .expect("the leader is on screen");
    let (rect, index) = (
        leader.visible,
        sprites
            .iter()
            .position(|sprite| sprite.object == FieldObject::Leader)
            .expect("listed"),
    );
    let pictures = MapPictures::load(runtime, &overlay).expect("the pictures load");
    let strips = SpriteStrips::load(runtime, &overlay, &sprites).expect("the strips load");
    let cram = runtime.cram();
    let draw = |sprites: &[FieldSprite], words: &[u16; 64]| {
        compose(&pictures, CAMERA, words, cram.live, sprites, &strips).expect("it draws")
    };
    assert_eq!(draw(&sprites, &cram.words), layer);
    // Omitted, the sprite's pixels are the map's: some showed over the base.
    let map = map_layer(&session, &overlay).expect("the map draws");
    let over_base = differing(&layer, &map, rect);
    assert!(over_base > 0 && compare(&map, rect).is_some());
    // Drawn above the overlay, it hides priority tiles the oracle shows.
    let mut above = layer.clone();
    strips
        .draw(&mut above, &sprites[index], &cram.words, cram.live)
        .expect("it draws");
    let under_overlay = differing(&above, &layer, rect);
    assert!(under_overlay > 0 && compare(&above, rect).is_some());
    // A pixel off along either axis.
    for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        let mut moved = sprites.clone();
        moved[index].rect.x += dx;
        moved[index].rect.y += dy;
        assert!(
            compare(&draw(&moved, &cram.words), rect).is_some(),
            "moved by ({dx}, {dy}) still matches"
        );
    }
    // Any other frame of its strip that draws differently.
    let own = sprites[index].frame.expect("drawn");
    let count = runtime
        .data()
        .sheet(&sprites[index].sheet)
        .expect("its sheet")
        .frame_count as i32;
    let mut frames = 0;
    for frame in 0..count {
        let mut other = sprites.clone();
        other[index].frame = Some(frame);
        let drawn = draw(&other, &cram.words);
        if frame != own && differing(&drawn, &layer, rect) > 0 {
            frames += 1;
            assert!(
                compare(&drawn, rect).is_some(),
                "frame {frame} still matches"
            );
        }
    }
    assert!(frames > 0, "another frame draws differently");
    // A low red bit flipped in any colour of its line that it draws.
    let line = usize::from(leader.line);
    let mut slots = 0;
    for slot in line * 16 + 1..line * 16 + 16 {
        let mut words = cram.words;
        words[slot] ^= 0x0002;
        let recoloured = draw(&sprites, &words);
        if differing(&recoloured, &layer, rect) > 0 {
            slots += 1;
            assert!(compare(&recoloured, rect).is_some(), "CRAM slot {slot}");
        }
    }
    assert!(slots > 0, "the sprite draws colours of its line");
    // One perturbed pixel is the first mismatch, at that pixel.
    let (x, y) = (rect.x + rect.width / 2, rect.y + rect.height / 2);
    let colour = layer.pixel(x as usize, y as usize).expect("inside");
    let mut perturbed = layer.clone();
    perturbed.put(x, y, colour.map(|channel| channel ^ 0x40));
    let mismatch = compare(&perturbed, rect).expect("the perturbed pixel differs");
    assert_eq!((mismatch.x, mismatch.y), (x as usize, y as usize));
    eprintln!(
        "field layer matched oracle frame 7675 exactly over {} drawn sprites \
         ({over_base} leader pixels over the base, {under_overlay} under priority tiles, \
         {frames} other frames and {slots} CRAM slots refused) and {known} overlay pixels \
         over the withheld one",
        objects(true).len()
    );
}

/// The oracle's pixel at (`x`, `y`).
fn oracle_pixel(oracle: &psiv_compare::Rgb, x: usize, y: usize) -> Option<[u8; 3]> {
    let at = (y * oracle.width + x) * 3;
    oracle
        .pixels
        .get(at..at + 3)
        .map(|pixel| [pixel[0], pixel[1], pixel[2]])
}

#[test]
fn after_a_scene_creates_field_objects_the_layer_refuses_unknown_sprites() {
    use psiv_core::{CharId, GameState, RetailLocation, RetailSave};
    use psiv_frame::software::Unsupported;
    use psiv_runtime::{Pad, Session};
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        return;
    };
    let mut game = GameState::new();
    game.set_party([Some(CharId(0)), Some(CharId(1)), None, None, None]);
    // The trigger row from the runtime's scene 94 camera test.
    let mut session = Session::start(GameData::load(&pack).unwrap())
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0,
                map_index: 0x5A,
                char_x: 32 * 16,
                char_y: 38 * 16,
            },
        })
        .unwrap();
    assert!(field_sprites(&session).is_ok());
    // Event $94 leaves its last set of field objects standing on return.
    assert!(session.debug_start_event(0x94));
    for _ in 0..4000 {
        session.frame(Pad::NEUTRAL);
        if !session.runtime().scene_active() {
            break;
        }
    }
    assert!(!session.runtime().scene_active());
    assert!(
        matches!(field_sprites(&session), Err(Unsupported::Sprite(reason)) if reason.contains("scene-created"))
    );
}

/// The three window rectangles in CAMP_MENU_LAYOUT at the same tick.
/// The oracle supplies only the expectation, including the selected cursor.
fn check_camp(view: &psiv_runtime::CampView, chrome: &CampChrome, oracle: &psiv_compare::Rgb) {
    let menu = CampMenu::default();
    let mut surface = Surface::default();
    let mut draw = |view: &psiv_runtime::CampView| {
        rasterize(&menu.draw_list(view, chrome), &mut surface).expect("the camp windows draw");
        surface.layer()
    };
    let mut layer = draw(view);
    let options = Rect::new(32, 16, 72, 120);
    let summary = Rect::new(208, 8, 96, 48);
    let money = Rect::new(24, 184, 104, 24);
    let compare = |layer: &Layer, rect| {
        first_mismatch(&rgb(layer), oracle, region(rect)).expect("same screen dimensions")
    };
    for rect in [options, summary, money] {
        layer.covered(rect).expect("opaque root window");
        assert_eq!(compare(&layer, rect), None, "camp {rect}");
        assert_eq!(
            region_rmse(&rgb(&layer), oracle, region(rect)).unwrap(),
            0.0
        );
    }
    assert!(layer.covered(BAND).is_err(), "the field remains separate");
    assert_eq!(view.root_selection, 0);
    let mut changed = view.clone();
    changed.root_selection = 1;
    let moved = draw(&changed);
    assert!(compare(&moved, options).is_some());
    assert_eq!(compare(&moved, summary), None);
    assert_eq!(draw(view).rgb(), layer.rgb());
    let [red, green, blue] = layer.pixel(31, 193).unwrap();
    layer.put(31, 193, [red ^ 1, green, blue]);
    let diff = compare(&layer, money).expect("one changed pixel");
    assert_eq!((diff.x, diff.y), (31, 193));
    eprintln!("matched the three camp windows in {ORACLE_FRAME}, 15744 pixels");
}

fn frame_rgb(frame: &Frame) -> Rgb {
    Rgb {
        width: WIDTH,
        height: HEIGHT,
        pixels: frame.rgb().to_vec(),
    }
}

// The map and sprites share the same world coordinates in a wider viewport.
// Only compare the native crop. The capture gives no evidence for the margins.
fn check_cached_field(canvas: &mut FieldCanvas, field: &AnimatedField<'_>, overlay: &PackOverlay) {
    let layer = field.field_layer(overlay).expect("uncached field");
    let native = FieldViewport::native(CAMERA);
    let wide = FieldViewport::new((CAMERA.0 - 40, CAMERA.1 - 1), 400, 226).unwrap();
    let cell = |x: usize, y: usize| Rect::new(x as i32, y as i32, 1, 1);
    for viewport in [native, wide, native] {
        let first = canvas.render_observed(field, overlay, viewport).unwrap();
        assert!(first.redrawn);
        let repeated = canvas.render_observed(field, overlay, viewport).unwrap();
        assert!(!repeated.redrawn);
        if viewport == native {
            assert!(canvas.to_layer().as_ref() == Some(&layer));
        } else {
            assert!(canvas.to_layer().is_none());
        }
        let (left, top) = viewport.origin();
        for (x, y) in pixels(SCREEN) {
            let u = x + (CAMERA.0 - left) as usize;
            let v = y + (CAMERA.1 - top) as usize;
            let known = layer.covered(cell(x, y)).is_ok();
            assert_eq!(
                canvas.covered(cell(u, v)).is_ok(),
                known,
                "coverage at ({x}, {y})"
            );
            if known {
                let [r, g, b] = layer.pixel(x, y).unwrap();
                assert_eq!(
                    canvas.pixel_rgba(u, v),
                    Some([r, g, b, 255]),
                    "field at ({x}, {y})"
                );
            }
        }
    }
}

#[test]
fn observed_field_with_camp_matches_oracle_frame_7675() {
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        return;
    };
    let (Some(frame_bytes), Some(vdp_bytes)) = (
        pinned(ORACLE_FRAME, ORACLE_SHA256),
        pinned(VDP_STATE, VDP_SHA256),
    ) else {
        return;
    };
    let oracle = camp_root::oracle_frame(&frame_bytes);
    let vdp = Vdp::parse(&vdp_bytes);
    let data = GameData::load(&pack).expect("the pack loads");
    let overlay = PackOverlay::base(&pack);
    let renderer = Renderer::load(&data, &overlay).expect("the software renderer loads");
    let (mut session, mut animation) = observed_at_shot(data, &overlay);
    assert_eq!(session.main_frame_count(), NATIVE_MAIN_FRAME_COUNT);
    assert_eq!(session.runtime().map_id().0, MAP);
    assert_eq!(session.runtime().camera().position(), CAMERA);
    assert!(session.camp_view().is_some());

    // Bare-session render still refuses camp; only the observed field path draws it.
    assert_eq!(renderer.render(&session), Err(Unsupported::Mode("camp")));

    // Setup receipt (`camp_fixture` / `PSIV_DEBUG_CAMP=1`): without the
    // explicit pin, the fixture's 29-tick lead-in idles slot 0 so ordinary
    // playback honestly renders idle frame 0 at (136, -8) — matching every
    // pixel outside slot 0 while differing from oracle's mid-step frame 1
    // inside slot 0's visible rect.
    let ordinary = animation.sample(&session, None);
    let mut canvas = FieldCanvas::new();
    check_cached_field(&mut canvas, &ordinary, &overlay);
    let ordinary_sprites = ordinary.field_sprites().expect("sprites place");
    let wanderer = ordinary_sprites
        .iter()
        .find(|sprite| sprite.object == FieldObject::Object(0))
        .expect("wanderer is present");
    assert_eq!(
        wanderer.frame,
        Some(0),
        "camp_fixture's 29 idle lead-in ticks leave slot 0 on idle frame 0 without the pin"
    );
    let wanderer_visible = on_screen(wanderer.rect).expect("wanderer is partly on screen");
    let ordinary_frame = renderer
        .render_field(&ordinary, &overlay)
        .expect("ordinary observed camp renders");
    ordinary_frame
        .covered(SCREEN)
        .expect("tracked wanderer covers all 320x224 pixels");
    let mut outside_wanderer = 0usize;
    let mut wanderer_diffs = 0usize;
    for (x, y) in pixels(SCREEN) {
        let in_wanderer = x >= wanderer_visible.x as usize
            && x < (wanderer_visible.x + wanderer_visible.width) as usize
            && y >= wanderer_visible.y as usize
            && y < (wanderer_visible.y + wanderer_visible.height) as usize;
        if in_wanderer {
            if ordinary_frame.pixel(x, y) != oracle_pixel(&oracle, x, y) {
                wanderer_diffs += 1;
            }
        } else {
            assert_eq!(
                ordinary_frame.pixel(x, y),
                oracle_pixel(&oracle, x, y),
                "ordinary camp pixel outside slot 0 ({x}, {y})"
            );
            outside_wanderer += 1;
        }
    }
    assert_eq!(
        outside_wanderer,
        WIDTH * HEIGHT - (wanderer_visible.width * wanderer_visible.height) as usize
    );
    assert!(
        wanderer_diffs > 0,
        "unpinned camp_fixture idle frame 0 must differ from oracle's mid-step frame 1"
    );

    // Explicit fixture-only opt-in resolves tape 22's suspended wanderer on
    // map $13 and matches all 320x224 = 71,680 pixels of frame 7675.
    let pinned_field = animation
        .sample(&session, None)
        .with_debug_camp_receipt(DebugCampReceiptPin::tape_22());
    check_cached_field(&mut canvas, &pinned_field, &overlay);
    let pinned_sprites = pinned_field.field_sprites().expect("sprites place");
    let pinned_wanderer = pinned_sprites
        .iter()
        .find(|sprite| sprite.object == FieldObject::Object(0))
        .expect("wanderer is present");
    assert_eq!(pinned_wanderer.frame, Some(DebugCampReceiptPin::FRAME));
    let table = vdp.sprites().expect("sprite table ends");
    let wanderer_entry = table
        .iter()
        .find(|entry| entry.rect == pinned_wanderer.rect)
        .expect("oracle sprite entry for wanderer");
    let wanderer_line = session
        .runtime()
        .data()
        .sheet(&pinned_wanderer.sheet)
        .and_then(psiv_data::Sheet::cram_line)
        .expect("wanderer sheet CRAM line");
    vdp.field_only(
        wanderer_visible,
        CAMERA,
        &[(wanderer_entry.link, wanderer_line)],
    )
    .expect("wanderer rect is unobscured field + sprite");

    let full = renderer
        .render_field(&pinned_field, &overlay)
        .expect("pinned camp-root renders");
    assert_eq!(
        renderer
            .render_field(&pinned_field, &overlay)
            .expect("repeatable"),
        full
    );
    full.covered(SCREEN)
        .expect("all 320x224 pixels are covered");
    assert_eq!(
        first_mismatch(&frame_rgb(&full), &oracle, region(SCREEN)).expect("comparable"),
        None,
        "full 320x224 camp-root mismatch"
    );
    assert_eq!(
        region_rmse(&frame_rgb(&full), &oracle, region(SCREEN)).expect("comparable"),
        0.0
    );

    // Negative controls:
    // 1. Perturbing a pixel inside camp, field band, leader, or pinned wanderer is located.
    for (x, y) in [
        (40, 24),
        (160, 150),
        (160, 100),
        (wanderer_visible.x + 8, wanderer_visible.y + 8),
    ] {
        let original = full.pixel(x as usize, y as usize).expect("inside");
        let mut perturbed = full.clone();
        perturbed.put(x, y, [original[0] ^ 1, original[1], original[2]]);
        let diff = first_mismatch(&frame_rgb(&perturbed), &oracle, region(SCREEN))
            .expect("comparable")
            .expect("perturbation differs");
        assert_eq!((diff.x, diff.y), (x as usize, y as usize));
    }

    // A cached debug draw cannot leak the pinned frame to the next ordinary draw.
    check_cached_field(&mut canvas, &animation.sample(&session, None), &overlay);

    // 2. Moving the camp cursor via session input changes the options window
    //    and breaks the full-frame match while keeping the field band intact.
    let mut scene = psiv_frame::scene::SceneVisuals::default();
    animation.begin_tick(&mut scene, Some(session.activity()));
    let step = session.frame(Pad::new(Button::Down));
    let moved_field = animation
        .observe(&session, &step)
        .expect("observed")
        .with_debug_camp_receipt(DebugCampReceiptPin::tape_22());
    assert_eq!(session.camp_view().expect("camp").root_selection, 1);
    let moved = renderer
        .render_field(&moved_field, &overlay)
        .expect("moved camp renders");
    moved.covered(SCREEN).expect("still full coverage");
    let options = Rect::new(32, 16, 72, 120);
    let cursor_diff = first_mismatch(&frame_rgb(&moved), &oracle, region(SCREEN))
        .expect("comparable")
        .expect("cursor move breaks match");
    assert!(
        (options.x as usize..(options.x + options.width) as usize).contains(&cursor_diff.x)
            && (options.y as usize..(options.y + options.height) as usize).contains(&cursor_diff.y),
        "cursor diff {cursor_diff} should land in options window"
    );
    assert_eq!(
        first_mismatch(&frame_rgb(&moved), &oracle, region(BAND)).expect("comparable"),
        None,
        "moving camp cursor leaves field band unchanged"
    );

    eprintln!(
        "camp_fixture setup matched {ORACLE_FRAME} across all {}x{} (71680) pixels \
         (unpinned fixture lead-in had {} idle-vs-step diffs in slot 0, explicit fixture pin resolved them)",
        WIDTH, HEIGHT, wanderer_diffs
    );
}

/// Builds an ordinary post-opening session on map `$13` at tape 22's pre-camp
/// idle frame `f7605`: Chaz at `(0x2F0, 0x150)`, slot 0 IDLE at cell `(46, 15)`
/// (`(736, 224)`, facing Up, `timer: 1`, `step: None`, `animation: None`), and
/// RNG seeded at `0xAD43_F2F3`. No `camp_fixture`, no `DebugCampReceiptPin`,
/// and no injected `WanderAnimation`.
fn pre_camp_idle_session(data: GameData, overlay: &PackOverlay) -> (Session, FieldAnimation) {
    let mut game = Session::start(data.clone())
        .new_game()
        .expect("new game builds")
        .runtime()
        .game()
        .clone();
    for id in [7, 21] {
        game.set(Flag::event(id)).expect("post-opening flag");
    }
    game.set_party([Some(CharId(0)), None, None, None, None]);
    game.set_money(500);
    let files = BattleFiles::load_overlay(overlay).expect("battle records");
    let mut session = Session::start(data)
        .with_battles(files)
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0xFFFF,
                map_index: MAP,
                char_x: 0x2F0,
                char_y: 0x140 + 16,
            },
        })
        .expect("map $13 save loads");
    session
        .debug_restore_object(
            0,
            Cell::new(46, 15),
            Direction::Up,
            WanderState {
                timer: 1,
                leash: Leash {
                    x_max: 4,
                    y_max: 4,
                    x: 4,
                    y: 1,
                },
                step: None,
                animation: None,
            },
        )
        .expect("slot 0 pre-camp idle state");
    session.debug_set_rng_seed(0xAD43_F2F3);
    let mut animation = FieldAnimation::default();
    animation.enter_field(&session);
    animation.display.clear();
    (session, animation)
}

fn step_observed_field(
    session: &mut Session,
    animation: &mut FieldAnimation,
    scene: &mut SceneVisuals,
    pad: Pad,
) {
    animation.begin_tick(scene, Some(session.activity()));
    let frame = session.frame(pad);
    animation
        .observe(session, &frame)
        .expect("field stays observed");
}

/// Runs `pre_camp_ticks` ordinary neutral field ticks from `f7605`, then opens
/// camp via `Button::Camp` and holds for `camp_hold_ticks` neutral ticks.
/// For tape 22's exact timing (`f7606` idle + `f7607..f7610` 4 Down steps +
/// `f7611` Camp + `f7612..f7675` hold): `pre_camp_ticks = 5, camp_hold_ticks = 64`.
fn run_ordinary_camp_from_idle(
    data: GameData,
    overlay: &PackOverlay,
    pre_camp_ticks: u32,
    camp_hold_ticks: u32,
) -> (Session, FieldAnimation) {
    let (mut session, mut animation) = pre_camp_idle_session(data, overlay);
    let mut scene = SceneVisuals::default();
    for _ in 0..pre_camp_ticks {
        step_observed_field(&mut session, &mut animation, &mut scene, Pad::NEUTRAL);
    }
    step_observed_field(
        &mut session,
        &mut animation,
        &mut scene,
        Pad::new(Button::Camp),
    );
    assert!(
        session.camp_view().is_some(),
        "ordinary Button::Camp opens camp"
    );
    for _ in 0..camp_hold_ticks {
        step_observed_field(&mut session, &mut animation, &mut scene, Pad::NEUTRAL);
    }
    (session, animation)
}

/// Ordinary-play proof on the retail pack (runs whenever `PSIV_RUNTIME_PACK`
/// or `runtime-pack/` is present, independent of `oracle/frames/`): stepping
/// from idle at `f7605` with `animation: None` through `f7606` (idle) and
/// `f7607..f7610` (4 real Down steps) into `Button::Camp` at `f7611` reproduces
/// frame 7675's exact pose and pixels with NO `DebugCampReceiptPin` and NO
/// injected `WanderAnimation`.
#[test]
fn ordinary_wander_into_camp_reproduces_7675_pose_on_retail_pack() {
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        return;
    };
    let data = GameData::load(&pack).expect("the pack loads");
    let overlay = PackOverlay::base(&pack);
    let renderer = Renderer::load(&data, &overlay).expect("the software renderer loads");

    // Step tick-by-tick from f7605 idle (animation: None) -> f7606 idle -> f7607..f7610 Down.
    let (mut session, mut animation) = pre_camp_idle_session(data.clone(), &overlay);
    let mut scene = SceneVisuals::default();
    let slot0 = |s: &Session| {
        s.runtime()
            .object_motions()
            .into_iter()
            .find(|m| m.npc_index == 0)
            .expect("slot 0 motion")
    };
    assert_eq!(
        slot0(&session).mapping,
        None,
        "f7605 starts with no injected animation"
    );
    // f7606: ordinary idle tick establishes (0, 0).
    step_observed_field(&mut session, &mut animation, &mut scene, Pad::NEUTRAL);
    let m7606 = slot0(&session);
    assert!(!m7606.stepping);
    assert_eq!(m7606.mapping, Some(0));
    assert_eq!(
        psiv_core::PixelPos::from_cell(m7606.cell),
        psiv_core::PixelPos { x: 736, y: 224 }
    );

    // f7607..f7610: 4 ordinary Down step ticks reach (736, 226) with mapping 1.
    for _ in 0..4 {
        step_observed_field(&mut session, &mut animation, &mut scene, Pad::NEUTRAL);
    }
    let m7610 = slot0(&session);
    assert!(m7610.stepping);
    assert_eq!(m7610.facing, Direction::Down);
    assert_eq!(m7610.mapping, Some(1));
    let base = psiv_core::PixelPos::from_cell(m7610.cell);
    assert_eq!(
        (base.x + m7610.offset_16ths.0, base.y + m7610.offset_16ths.1),
        (736, 226)
    );

    // f7611: ordinary Button::Camp opens camp and suspends the field; f7612..f7675 hold.
    step_observed_field(
        &mut session,
        &mut animation,
        &mut scene,
        Pad::new(Button::Camp),
    );
    assert!(session.camp_view().is_some());
    for _ in 0..64 {
        step_observed_field(&mut session, &mut animation, &mut scene, Pad::NEUTRAL);
    }

    // Ordinary sample (NO DebugCampReceiptPin): slot 0 holds frame 1 at (136, -8)
    // and matches the explicit pinned setup receipt pixel-for-pixel across all 71,680 pixels.
    let ordinary = animation.sample(&session, None);
    let wanderer = ordinary
        .field_sprites()
        .expect("sprites place")
        .into_iter()
        .find(|s| s.object == FieldObject::Object(0))
        .expect("slot 0 sprite");
    assert_eq!(wanderer.frame, Some(1));
    assert_eq!(wanderer.rect, Rect::new(136, -8, 16, 32));
    let ordinary_frame = renderer
        .render_field(&ordinary, &overlay)
        .expect("ordinary camp renders");
    ordinary_frame
        .covered(SCREEN)
        .expect("all 71,680 pixels covered with no debug pin");

    let (setup_session, mut setup_anim) = observed_at_shot(data.clone(), &overlay);
    let setup_pinned = setup_anim
        .sample(&setup_session, None)
        .with_debug_camp_receipt(DebugCampReceiptPin::tape_22());
    let setup_frame = renderer
        .render_field(&setup_pinned, &overlay)
        .expect("setup pinned renders");
    assert_eq!(
        ordinary_frame, setup_frame,
        "ordinary f7605->f7610->f7675 playback matches pinned camp_fixture across all 71,680 pixels"
    );

    // Perturbation 1 (early camp at f7607 instead of f7611): slot 0 stayed idle
    // facing Up at (736, 224) with mapping 0 (`walk_up[0]`, strip frame 3),
    // differing from the baseline frame.
    let (early_session, mut early_anim) =
        run_ordinary_camp_from_idle(data.clone(), &overlay, 1, 64);
    assert_eq!(slot0(&early_session).facing, Direction::Up);
    assert_eq!(slot0(&early_session).mapping, Some(0));
    let early_field = early_anim.sample(&early_session, None);
    let early_wanderer = early_field
        .field_sprites()
        .unwrap()
        .into_iter()
        .find(|s| s.object == FieldObject::Object(0))
        .unwrap();
    assert_eq!(early_wanderer.frame, Some(3));
    assert_eq!(early_wanderer.rect, Rect::new(136, -10, 16, 32));
    let early_frame = renderer.render_field(&early_field, &overlay).unwrap();
    assert_ne!(
        early_frame, ordinary_frame,
        "opening camp early changes slot 0"
    );

    // Perturbation 2 (late camp at f7613, 2 extra step ticks): slot 0 advances
    // to (736, 227) at screen (136, -7), differing from the baseline frame.
    let (late_session, mut late_anim) = run_ordinary_camp_from_idle(data, &overlay, 7, 64);
    let late_field = late_anim.sample(&late_session, None);
    let late_wanderer = late_field
        .field_sprites()
        .unwrap()
        .into_iter()
        .find(|s| s.object == FieldObject::Object(0))
        .unwrap();
    assert_eq!(late_wanderer.rect, Rect::new(136, -7, 16, 32));
    let late_frame = renderer.render_field(&late_field, &overlay).unwrap();
    assert_ne!(
        late_frame, ordinary_frame,
        "opening camp late shifts slot 0"
    );

    // Perturbation 3: closing camp resumes slot 0's step and advances to mapping 2.
    step_observed_field(
        &mut session,
        &mut animation,
        &mut scene,
        Pad::new(Button::Cancel),
    );
    assert!(session.camp_view().is_none());
    let mut hit_mapping_2 = false;
    for _ in 0..8 {
        step_observed_field(&mut session, &mut animation, &mut scene, Pad::NEUTRAL);
        if slot0(&session).mapping == Some(2) {
            hit_mapping_2 = true;
            break;
        }
    }
    assert!(
        hit_mapping_2,
        "closing camp resumes FieldObj_Animate2 to mapping 2"
    );
}

/// Separate ordinary-play oracle proof (NO `camp_fixture`, NO
/// `DebugCampReceiptPin`, NO injected `WanderAnimation`): drives map `$13`
/// from idle at `f7605` through `f7606..f7610` real steps into `Button::Camp`
/// at `f7611` and verifies all 320x224 = 71,680 pixels against `frame_7675.png`
/// at `rmse=0`, with baseline and perturbation controls.
#[test]
fn ordinary_wander_into_camp_matches_oracle_frame_7675() {
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        return;
    };
    let (Some(frame_bytes), Some(vdp_bytes)) = (
        pinned(ORACLE_FRAME, ORACLE_SHA256),
        pinned(VDP_STATE, VDP_SHA256),
    ) else {
        return;
    };
    let oracle = camp_root::oracle_frame(&frame_bytes);
    let vdp = Vdp::parse(&vdp_bytes);
    let data = GameData::load(&pack).expect("the pack loads");
    let overlay = PackOverlay::base(&pack);
    let renderer = Renderer::load(&data, &overlay).expect("the software renderer loads");

    let (mut session, mut animation) = run_ordinary_camp_from_idle(data.clone(), &overlay, 5, 64);
    assert_eq!(session.runtime().map_id().0, MAP);
    assert_eq!(session.runtime().camera().position(), CAMERA);
    assert!(session.camp_view().is_some());

    let ordinary = animation.sample(&session, None);
    let mut canvas = FieldCanvas::new();
    check_cached_field(&mut canvas, &ordinary, &overlay);
    let sprites = ordinary.field_sprites().expect("sprites place");
    let wanderer = sprites
        .iter()
        .find(|sprite| sprite.object == FieldObject::Object(0))
        .expect("wanderer is present");
    assert_eq!(
        wanderer.frame,
        Some(1),
        "ordinary playback reaches walk-down frame 1 without DebugCampReceiptPin"
    );
    let wanderer_visible = on_screen(wanderer.rect).expect("wanderer is partly on screen");
    let table = vdp.sprites().expect("sprite table ends");
    let wanderer_entry = table
        .iter()
        .find(|entry| entry.rect == wanderer.rect)
        .expect("oracle sprite entry for wanderer");
    let wanderer_line = session
        .runtime()
        .data()
        .sheet(&wanderer.sheet)
        .and_then(psiv_data::Sheet::cram_line)
        .expect("wanderer sheet CRAM line");
    vdp.field_only(
        wanderer_visible,
        CAMERA,
        &[(wanderer_entry.link, wanderer_line)],
    )
    .expect("wanderer rect is unobscured field + sprite");

    let full = renderer
        .render_field(&ordinary, &overlay)
        .expect("ordinary camp-root renders");
    full.covered(SCREEN)
        .expect("all 320x224 pixels are covered on ordinary playback");
    assert_eq!(
        first_mismatch(&frame_rgb(&full), &oracle, region(SCREEN)).expect("comparable"),
        None,
        "full 320x224 ordinary camp-root mismatch"
    );
    assert_eq!(
        region_rmse(&frame_rgb(&full), &oracle, region(SCREEN)).expect("comparable"),
        0.0
    );

    // Perturbation 1: flipping a pixel in camp, band, leader, or wanderer is located.
    for (x, y) in [
        (40, 24),
        (160, 150),
        (160, 100),
        (wanderer_visible.x + 8, wanderer_visible.y + 8),
    ] {
        let original = full.pixel(x as usize, y as usize).expect("inside");
        let mut perturbed = full.clone();
        perturbed.put(x, y, [original[0] ^ 1, original[1], original[2]]);
        let diff = first_mismatch(&frame_rgb(&perturbed), &oracle, region(SCREEN))
            .expect("comparable")
            .expect("perturbation differs");
        assert_eq!((diff.x, diff.y), (x as usize, y as usize));
    }

    // Perturbation 2: opening camp early (at f7607 while idle) mismatches inside slot 0.
    let (early_session, mut early_anim) =
        run_ordinary_camp_from_idle(data.clone(), &overlay, 1, 64);
    let early = renderer
        .render_field(&early_anim.sample(&early_session, None), &overlay)
        .unwrap();
    let early_diff = first_mismatch(&frame_rgb(&early), &oracle, region(SCREEN))
        .expect("comparable")
        .expect("early camp must differ from frame 7675");
    assert!(
        (wanderer_visible.x as usize..(wanderer_visible.x + wanderer_visible.width) as usize)
            .contains(&early_diff.x),
        "early camp diff {early_diff} should land in slot 0"
    );

    // Perturbation 3: moving the camp cursor via Button::Down breaks the oracle match.
    let mut scene = SceneVisuals::default();
    step_observed_field(
        &mut session,
        &mut animation,
        &mut scene,
        Pad::new(Button::Down),
    );
    let moved = renderer
        .render_field(&animation.sample(&session, None), &overlay)
        .unwrap();
    assert!(
        first_mismatch(&frame_rgb(&moved), &oracle, region(SCREEN))
            .expect("comparable")
            .is_some(),
        "cursor movement breaks oracle match"
    );

    eprintln!(
        "ordinary observed camp-root (f7605->f7610->f7675, no pin) matched {ORACLE_FRAME} \
         across all {}x{} (71680) pixels at rmse=0",
        WIDTH, HEIGHT
    );
}
