//! Check complete shop and inn windows at known Piata tape frames (#886).
//!
//! Two complementary paths compare the same nine hash-pinned Piata captures:
//! - direct `CampChrome` window rasterization (bare window layer, no field);
//! - production observed `Renderer::render_field`, starting from an ordinary
//!   `RetailSave` built from `new_game`'s snapshot one cell below each counter,
//!   facing Up and opening the counter via normal pad input while observing
//!   every frame with `FieldAnimation`.
//!
//! Both paths prove exact window parity (`first_mismatch == None`,
//! `region_rmse == 0.0`) on the covered shop/inn windows, without claiming
//! full-frame tape synchronization (menu clocks, message reveal progress, and
//! field actor/follower positions outside the compared windows are distinct).
use psiv_compare::{Mismatch, Rgb, first_mismatch, region_rmse};
use psiv_core::{Cell, Direction, GameState, RetailLocation, RetailSave, StateSnapshot};
use psiv_data::{BattleFiles, GameData, PackOverlay};
use psiv_frame::animation::FieldAnimation;
use psiv_frame::camp::CampChrome;
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::{Renderer, Unsupported};
use psiv_frame::surface::{Sheet, Surface};
use psiv_frame::window::rasterize;
use psiv_frame::{Frame, HEIGHT, Layer, Rect, WIDTH};
use psiv_runtime::{Activity, Button, Pad, Routed, RuntimeEvent, Session, ShopPage};
use std::path::PathBuf;
use std::sync::Arc;

#[path = "support/reference.rs"]
mod reference;
use reference::{pinned, region, rgb, verify};

const FULL: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);
const PURSE: Rect = Rect::new(16, 16, 104, 24);
const PORTRAIT: Rect = Rect::new(48, 56, 48, 48);
const CHOICES: Rect = Rect::new(40, 112, 64, 40);
const REST: Rect = Rect::new(48, 112, 56, 40);
const BUY: Rect = Rect::new(112, 48, 160, 24);
const SELL: Rect = Rect::new(144, 16, 112, 24);
const CONFIRM: Rect = Rect::new(56, 104, 56, 40);
/// Transparent gap strictly between `PURSE` (x 16..120) and `SELL` (x 144..256),
/// above `BUY` (y 48..72) and `MAIN_MESSAGE` (y 160..208).
const FIELD_GAP: Rect = Rect::new(120, 16, 24, 24);

const FRAMES: &str = "oracle/frames/shop-piata";
fn reference_frame(frame: u64) -> psiv_compare::Rgb {
    let (png, raw) = match frame {
        9429 => (
            "f1e66e4bddcc2cae36c03061a99fa034edb1d6ad02f57e3eeb08d4af34bca8c3",
            "a7963a23944be6eb9882019af33a26f8404f6cce9d867ab1cd8290b0a4152583",
        ),
        9581 => (
            "85c17eac0d21470faae62e9184e6f15cfe08a51f78d39f04b19782541d5b3ae5",
            "22e426fcbed5e30710e683dee5f7f4ced522fe3e7ee98b29d9b65d6ad58a5e76",
        ),
        10152 => (
            "f67c0f74c9fb08848069621b9187f315991424ad517b6ed80bd2d8f5a477400b",
            "0f354ee1172884667a1df7762e38047b0d8a642799dd23de0aa8b51b59c68abf",
        ),
        10309 => (
            "bbaba97155730193c91a27fedba745961cad46a9f2363d744097e47b4c6647bb",
            "84d8a389f70b7896db21e3707adf429b673dd5d7d2a20e6096dcbd4031a91a16",
        ),
        10405 => (
            "781ba95c2a8a0884cc623cd9ecc1eecfe3247a236e921f9a28fb04f3b5318dfe",
            "6d94b7f3621d44dc916716a7040d3f3c32d60de3fa432776bc423a2c51b72c5f",
        ),
        10777 => (
            "77a644303ccd95bde6857a596e0396871881f84cbe9859e6ea4dc916c2429ddd",
            "961d048cef91bfb649683e0f322c8036a93fa988fcf9d14c897a5714f696b57c",
        ),
        10901 => (
            "bccad85181423b078d3fe7a322daaf2070f897aeae84938c35fb9c64c87230c7",
            "7ca19a180140e21c93099dc55a263d0224173593701f6e8a137d922a403adbc9",
        ),
        11025 => (
            "1713f2c8ca721e652398f48c876da5baaa569648499aae92e5838c1c22698160",
            "a2122295e28ccd89f7455344a8c33a432960fb0d211a54d6a884dbfab5318fb6",
        ),
        11173 => (
            "015a850f3945a9e13c5623c3a0516d7d67c249d9314764c475df09f229cb9b74",
            "b5d7f694d61def0826bc14eb9a9ad6c3a0831ba2107daf15f0732476916ab2cd",
        ),
        _ => panic!("missing pins for frame {frame}"),
    };
    let path = format!("{FRAMES}/frame_{frame}.png");
    let bytes = pinned(&path, png).expect("the Piata capture set is incomplete");
    verify(&bytes, frame, raw)
}

struct Shop {
    session: Session,
    chrome: CampChrome,
    portrait: Arc<Sheet>,
}

impl Shop {
    fn open(mount: &PackOverlay, data: GameData, counter: usize) -> Self {
        let set = data.dialogue().unwrap();
        let chrome = CampChrome::new(
            &Sheet::read_indexed(mount, &set.window.png).unwrap(),
            Sheet::read_indexed(mount, "dialogue/menu_font.png").unwrap(),
            &set,
        )
        .unwrap();
        let mut session = Session::start(data)
            .with_battles(BattleFiles::load_overlay(mount).unwrap())
            .new_game()
            .unwrap();
        assert!(session.open_shop_counter(counter));
        session.frame(Pad::NEUTRAL);
        let view = session.shop_view().unwrap();
        assert_eq!(view.counter.id, counter);
        let path = view.counter.portrait_png.as_deref().unwrap();
        let portrait = Arc::new(Sheet::read_indexed(mount, path).unwrap());
        Self {
            session,
            chrome,
            portrait,
        }
    }

    fn press(&mut self, button: Button) {
        self.session.frame(Pad::new(button));
        self.session.frame(Pad::NEUTRAL);
    }

    fn draw(&self, change: impl FnOnce(&mut psiv_runtime::ShopView)) -> Layer {
        let mut view = self.session.shop_view().unwrap().clone();
        change(&mut view);
        let list = self.chrome.shop(&view, Some(&self.portrait));
        let mut surface = Surface::default();
        rasterize(&list, &mut surface).unwrap();
        surface.layer()
    }

    fn check(&self, page: ShopPage, frame: u64, more: &[Rect]) {
        assert_eq!(self.session.shop_view().unwrap().page, page);
        let expected = reference_frame(frame);
        let layer = self.draw(|_| {});
        let actual = rgb(&layer);
        for &rect in [PURSE, PORTRAIT].iter().chain(more) {
            layer.covered(rect).expect("opaque shop window");
            let r = region(rect);
            assert_eq!(
                first_mismatch(&actual, &expected, r).unwrap(),
                None,
                "{page:?} at {frame} {rect:?}"
            );
            assert_eq!(region_rmse(&actual, &expected, r).unwrap(), 0.0);
        }
        let changed = self.draw(|v| v.money += 1);
        assert!(
            first_mismatch(&rgb(&changed), &expected, region(PURSE))
                .unwrap()
                .is_some()
        );
        if more.contains(&CONFIRM) {
            let other = self.draw(|v| v.confirm_selection ^= 1);
            assert!(
                first_mismatch(&rgb(&other), &expected, region(CONFIRM))
                    .unwrap()
                    .is_some()
            );
        }
        assert!(
            layer.covered(FIELD_GAP).is_err(),
            "bare window layer leaves field gap uncovered"
        );
        assert!(
            layer.covered(FULL).is_err(),
            "bare window layer is not a full frame"
        );
        assert_eq!(self.draw(|_| {}).rgb(), layer.rgb());
    }
}

fn local_inputs() -> Option<PathBuf> {
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        eprintln!("no local pack, skipping Piata windows");
        return None;
    };
    match std::fs::symlink_metadata(psiv_testkit::repo_root().join(FRAMES)) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("no Piata captures, skipping");
            return None;
        }
        other => {
            other.expect("can check the Piata captures");
        }
    }
    Some(pack)
}

fn frame_rgb(frame: &Frame) -> Rgb {
    Rgb {
        width: WIDTH,
        height: HEIGHT,
        pixels: frame.rgb().to_vec(),
    }
}

fn contains(rect: Rect, x: i32, y: i32) -> bool {
    (rect.x..rect.x + rect.width).contains(&x) && (rect.y..rect.y + rect.height).contains(&y)
}

fn step_observed(
    session: &mut Session,
    animation: &mut FieldAnimation,
    scene: &mut SceneVisuals,
    pad: Pad,
) -> psiv_runtime::Frame {
    animation.begin_tick(scene, Some(session.activity()));
    let frame = session.frame(pad);
    for event in &frame.events {
        assert!(
            !matches!(
                event,
                RuntimeEvent::SceneFaulted { .. }
                    | RuntimeEvent::MapRefreshFailed { .. }
                    | RuntimeEvent::EncounterRolled { .. }
            ),
            "unexpected runtime event while driving Piata shop: {event:?}"
        );
    }
    animation
        .observe(session, &frame)
        .expect("observed field stays active");
    frame
}

fn press_observed(
    session: &mut Session,
    animation: &mut FieldAnimation,
    scene: &mut SceneVisuals,
    button: Button,
) -> psiv_runtime::Frame {
    let pressed = step_observed(session, animation, scene, Pad::new(button));
    step_observed(session, animation, scene, Pad::NEUTRAL);
    pressed
}

struct ObservedShop {
    session: Session,
    animation: FieldAnimation,
    scene: SceneVisuals,
}

impl ObservedShop {
    fn open(
        data: GameData,
        battles: BattleFiles,
        base_snapshot: &StateSnapshot,
        counter: usize,
        money_delta: u32,
    ) -> Self {
        let row = data
            .shops()
            .expect("pack has shops.json")
            .counters
            .iter()
            .find(|row| row.id == counter)
            .unwrap_or_else(|| panic!("missing shop counter row {counter}"))
            .clone();
        let mut game = GameState::from_snapshot(base_snapshot);
        if money_delta != 0 {
            game.set_money(game.money() + money_delta);
        }
        // Shopkeeper stands at (x_cell, y_cell), counter tile at (x_cell, y_cell + 1);
        // place the party one cell below the counter at (x_cell, y_cell + 2).
        let stand = Cell::new(row.x_cell, row.y_cell + 2);
        let save = RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0,
                map_index: row.map_id,
                char_x: stand.x * 16,
                char_y: stand.y * 16,
            },
        };
        let mut session = Session::start(data)
            .with_battles(battles)
            .from_save(save)
            .expect("ordinary save loads on Piata map");
        let mut animation = FieldAnimation::default();
        let mut scene = SceneVisuals::default();
        animation.enter_field(&session);
        for _ in 0..20 {
            step_observed(&mut session, &mut animation, &mut scene, Pad::NEUTRAL);
        }
        assert!(
            animation.display.transition().is_none(),
            "game-start fade cleared before approaching counter {counter}"
        );
        assert!(
            session.runtime().cram().live,
            "live CRAM palette active on map {:#x}",
            row.map_id
        );

        // Push into the solid counter via normal pad input to face Up without moving off cell.
        for _ in 0..4 {
            step_observed(
                &mut session,
                &mut animation,
                &mut scene,
                Pad::new(Button::Up),
            );
        }
        step_observed(&mut session, &mut animation, &mut scene, Pad::NEUTRAL);
        assert_eq!(session.runtime().map_id().0, row.map_id);
        assert_eq!(session.runtime().state().cell(), stand);
        assert_eq!(session.runtime().state().facing(), Direction::Up);

        // Open the counter through normal Speak input and prove the expected counter routed.
        let opened = step_observed(
            &mut session,
            &mut animation,
            &mut scene,
            Pad::new(Button::Speak),
        );
        assert!(
            opened.routed.iter().any(
                |routed| matches!(routed, Routed::ShopOpened { counter: id } if *id == counter)
            ),
            "expected Routed::ShopOpened {{ counter: {counter} }}, got {:?}",
            opened.routed
        );
        // Release the opening Speak press so the shop menu listens cleanly.
        step_observed(&mut session, &mut animation, &mut scene, Pad::NEUTRAL);
        assert_eq!(session.activity(), Activity::Shop);
        assert_eq!(session.shop_view().unwrap().counter.id, counter);

        Self {
            session,
            animation,
            scene,
        }
    }

    fn press(&mut self, button: Button) {
        press_observed(
            &mut self.session,
            &mut self.animation,
            &mut self.scene,
            button,
        );
    }

    fn render(&mut self, renderer: &Renderer, mount: &PackOverlay) -> Frame {
        let field = self.animation.sample(&self.session, None);
        renderer
            .render_field(&field, mount)
            .expect("observed field shop renders")
    }
}

struct ObservedPair {
    main: ObservedShop,
    changed_money: ObservedShop,
}

impl ObservedPair {
    fn open(
        data: &GameData,
        battles: &BattleFiles,
        base_snapshot: &StateSnapshot,
        counter: usize,
    ) -> Self {
        Self {
            main: ObservedShop::open(data.clone(), battles.clone(), base_snapshot, counter, 0),
            changed_money: ObservedShop::open(
                data.clone(),
                battles.clone(),
                base_snapshot,
                counter,
                1,
            ),
        }
    }

    fn press(&mut self, button: Button) {
        self.main.press(button);
        self.changed_money.press(button);
    }

    fn check(
        &mut self,
        renderer: &Renderer,
        mount: &PackOverlay,
        page: ShopPage,
        frame: u64,
        more: &[Rect],
    ) -> Frame {
        assert_eq!(self.main.session.shop_view().unwrap().page, page);
        assert_eq!(self.changed_money.session.shop_view().unwrap().page, page);
        assert_eq!(
            renderer.render(&self.main.session),
            Err(Unsupported::Mode("shop")),
            "bare snapshot must refuse shop; only observed render_field draws it"
        );

        let before = (
            self.main.session.main_frame_count(),
            self.main.session.runtime().rng_seed(),
            self.main.session.shop_view().cloned(),
        );
        let field = self.main.animation.sample(&self.main.session, None);
        let rendered = renderer
            .render_field(&field, mount)
            .expect("observed field shop renders");
        // Repeated-draw and zero-mutation control.
        assert_eq!(renderer.render_field(&field, mount).unwrap(), rendered);
        assert_eq!(
            (
                self.main.session.main_frame_count(),
                self.main.session.runtime().rng_seed(),
                self.main.session.shop_view().cloned(),
            ),
            before
        );

        let expected = reference_frame(frame);
        let actual = frame_rgb(&rendered);
        let windows: Vec<Rect> = [PURSE, PORTRAIT].iter().chain(more).copied().collect();
        for &rect in &windows {
            rendered.covered(rect).expect("opaque shop window covered");
            let r = region(rect);
            assert_eq!(
                first_mismatch(&actual, &expected, r).unwrap(),
                None,
                "observed {page:?} at {frame} {rect:?}"
            );
            assert_eq!(region_rmse(&actual, &expected, r).unwrap(), 0.0);
        }

        // Window vs full-frame distinction:
        // 1. Observed `render_field` covers the full 320x224 Piata indoor frame
        //    and preserves the live underlying field in transparent gaps (whereas
        //    the bare `CampChrome` window layer leaves `FIELD_GAP` and `FULL`
        //    uncovered).
        rendered
            .covered(FULL)
            .expect("observed Piata indoor field + shop covers the full 320x224 frame");
        rendered
            .covered(FIELD_GAP)
            .expect("transparent gap is covered by the underlying observed field");
        let base_field = field.field_layer(mount).expect("underlying field draws");
        base_field
            .covered(FIELD_GAP)
            .expect("underlying field covers the transparent gap");
        for y in FIELD_GAP.y..FIELD_GAP.y + FIELD_GAP.height {
            for x in FIELD_GAP.x..FIELD_GAP.x + FIELD_GAP.width {
                assert_eq!(
                    rendered.pixel(x as usize, y as usize),
                    base_field.pixel(x as usize, y as usize),
                    "transparent gap ({x}, {y}) preserves underlying field"
                );
            }
        }
        // 2. Full-frame pixels do not claim tape synchronization: ordinary from_save
        //    field/follower/message-clock state outside the compared windows differs.
        assert!(
            first_mismatch(&actual, &expected, region(FULL))
                .unwrap()
                .is_some(),
            "full 320x224 frame at {frame} should remain distinct from window-only parity"
        );

        // Region negative control: flipping a single pixel inside each compared window
        // pinpoints that exact coordinate in every window containing it while leaving
        // every disjoint compared window exact.
        for &rect in &windows {
            let (px, py) = (rect.x + 8, rect.y + 8);
            let orig = rendered.pixel(px as usize, py as usize).unwrap();
            let flipped = [orig[0] ^ 1, orig[1], orig[2]];
            let mut perturbed = rendered.clone();
            perturbed.put(px, py, flipped);
            let perturbed_rgb = frame_rgb(&perturbed);
            let expected_diff = Some(Mismatch {
                x: px as usize,
                y: py as usize,
                left: flipped,
                right: orig,
            });
            assert_eq!(
                first_mismatch(&perturbed_rgb, &expected, region(rect)).unwrap(),
                expected_diff,
                "region perturbation control for {page:?} at {frame} {rect:?}"
            );
            assert!(region_rmse(&perturbed_rgb, &expected, region(rect)).unwrap() > 0.0);
            for &other in &windows {
                if other == rect {
                    continue;
                }
                if contains(other, px, py) {
                    assert_eq!(
                        first_mismatch(&perturbed_rgb, &expected, region(other)).unwrap(),
                        expected_diff,
                        "overlapping {other:?} must also observe perturbation at ({px}, {py})"
                    );
                } else {
                    assert_eq!(
                        first_mismatch(&perturbed_rgb, &expected, region(other)).unwrap(),
                        None,
                        "perturbing {rect:?} must not disturb disjoint {other:?}"
                    );
                }
            }
        }

        // Changed-money negative control through real production render_field (+1 meseta):
        // breaks PURSE while keeping PORTRAIT and every other compared window exact.
        let changed = self.changed_money.render(renderer, mount);
        changed.covered(PURSE).expect("changed purse covered");
        let changed_rgb = frame_rgb(&changed);
        assert!(
            first_mismatch(&changed_rgb, &expected, region(PURSE))
                .unwrap()
                .is_some(),
            "changed money must break PURSE at {frame}"
        );
        assert!(region_rmse(&changed_rgb, &expected, region(PURSE)).unwrap() > 0.0);
        for &unchanged in [PORTRAIT].iter().chain(more) {
            assert_eq!(
                first_mismatch(&changed_rgb, &expected, region(unchanged)).unwrap(),
                None,
                "changed money must leave {unchanged:?} intact at {frame}"
            );
        }

        rendered
    }

    /// Real pad cursor negative control: moves YES -> NO (`Button::Down`), proves
    /// `cursor_rect` differs from `frame` while all other compared windows still match,
    /// and optionally restores NO -> YES (`Button::Up`) when the sequence continues.
    fn check_cursor_negative(
        &mut self,
        renderer: &Renderer,
        mount: &PackOverlay,
        frame: u64,
        cursor_rect: Rect,
        unchanged: &[Rect],
        restore: bool,
    ) {
        let expected = reference_frame(frame);
        self.main.press(Button::Down);
        let moved = self.main.render(renderer, mount);
        moved
            .covered(cursor_rect)
            .expect("moved cursor window covered");
        let moved_rgb = frame_rgb(&moved);
        assert!(
            first_mismatch(&moved_rgb, &expected, region(cursor_rect))
                .unwrap()
                .is_some(),
            "moving cursor down must break {cursor_rect:?} at {frame}"
        );
        assert!(region_rmse(&moved_rgb, &expected, region(cursor_rect)).unwrap() > 0.0);
        for &rect in unchanged {
            assert_eq!(
                first_mismatch(&moved_rgb, &expected, region(rect)).unwrap(),
                None,
                "moving cursor must leave {rect:?} intact at {frame}"
            );
        }
        if restore {
            self.main.press(Button::Up);
            let restored = self.main.render(renderer, mount);
            assert_eq!(
                first_mismatch(&frame_rgb(&restored), &expected, region(cursor_rect)).unwrap(),
                None,
                "restoring cursor must re-match {cursor_rect:?} at {frame}"
            );
        }
    }
}

#[test]
fn the_piata_shop_and_inn_windows_match_the_reference() {
    let Some(pack) = local_inputs() else {
        return;
    };
    let mount = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    // Tape 26, inn at map $19.
    let mut inn = Shop::open(&mount, data.clone(), 0);
    inn.check(ShopPage::InnGreeting, 9429, &[]);
    inn.press(Button::Speak);
    inn.check(ShopPage::InnConfirm, 10152, &[REST]);

    // Tape 23, store at map $1B. Some first frames of marked steps
    // precede the corresponding windows, so use visible page boundaries.
    let mut shop = Shop::open(&mount, data, 12);
    shop.check(ShopPage::Greeting, 9581, &[CHOICES]);
    shop.press(Button::Speak);
    shop.press(Button::Speak);
    shop.check(ShopPage::BuyList, 10309, &[CHOICES, BUY]);
    shop.press(Button::Speak);
    shop.check(ShopPage::BuyConfirm, 10405, &[CHOICES, BUY, CONFIRM]);
    shop.press(Button::Speak);
    shop.press(Button::Speak);
    shop.check(ShopPage::Root, 10777, &[CHOICES]);
    shop.press(Button::Down);
    shop.check(ShopPage::Root, 10901, &[CHOICES]);
    shop.press(Button::Speak);
    shop.check(ShopPage::SellList, 11025, &[CHOICES, SELL]);
    shop.press(Button::Speak);
    shop.check(ShopPage::SellConfirm, 11173, &[CHOICES, SELL, CONFIRM]);
    eprintln!("all nine shop and inn window comparisons matched exactly");
}

#[test]
fn observed_field_piata_shop_and_inn_windows_match_the_reference() {
    let Some(pack) = local_inputs() else {
        return;
    };
    let mount = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    let battles = BattleFiles::load_overlay(&mount).unwrap();
    let renderer = Renderer::load(&data, &mount).unwrap();

    // Ordinary new-game state snapshot shared as the RetailSave starting point.
    let initial = Session::start(data.clone())
        .with_battles(battles.clone())
        .new_game()
        .unwrap();
    let base_snapshot = initial.runtime().game().snapshot();

    // Tape 26, Piata inn (counter 0, map $19): walk/face Up and open via normal pad.
    let mut inn = ObservedPair::open(&data, &battles, &base_snapshot, 0);
    inn.check(&renderer, &mount, ShopPage::InnGreeting, 9429, &[]);
    inn.press(Button::Speak);
    inn.check(&renderer, &mount, ShopPage::InnConfirm, 10152, &[REST]);
    inn.check_cursor_negative(&renderer, &mount, 10152, REST, &[PURSE, PORTRAIT], false);

    // Tape 23, Piata item shop (counter 12, map $1B): walk/face Up and open via normal pad.
    let mut shop = ObservedPair::open(&data, &battles, &base_snapshot, 12);
    // Skipped-draw twin: receives the same pad inputs without intermediate render_field calls.
    let mut skipped_twin = ObservedShop::open(data.clone(), battles.clone(), &base_snapshot, 12, 0);
    let greeting = shop.check(&renderer, &mount, ShopPage::Greeting, 9581, &[CHOICES]);
    for button in [Button::Speak, Button::Speak] {
        shop.press(button);
        skipped_twin.press(button);
    }
    shop.check(&renderer, &mount, ShopPage::BuyList, 10309, &[CHOICES, BUY]);
    shop.press(Button::Speak);
    skipped_twin.press(Button::Speak);
    shop.check(
        &renderer,
        &mount,
        ShopPage::BuyConfirm,
        10405,
        &[CHOICES, BUY, CONFIRM],
    );
    // CONFIRM overlaps CHOICES, so check disjoint windows stay intact when toggling YES -> NO.
    shop.check_cursor_negative(
        &renderer,
        &mount,
        10405,
        CONFIRM,
        &[PURSE, PORTRAIT, BUY],
        true,
    );
    skipped_twin.press(Button::Down);
    skipped_twin.press(Button::Up);
    for button in [Button::Speak, Button::Speak] {
        shop.press(button);
        skipped_twin.press(button);
    }
    let root_buy = shop.check(&renderer, &mount, ShopPage::Root, 10777, &[CHOICES]);
    // Post-purchase PURSE (80 meseta) differs from pre-purchase PURSE (100 meseta).
    assert!(
        first_mismatch(
            &frame_rgb(&greeting),
            &reference_frame(10777),
            region(PURSE)
        )
        .unwrap()
        .is_some()
    );
    shop.press(Button::Down);
    skipped_twin.press(Button::Down);
    let root_sell = shop.check(&renderer, &mount, ShopPage::Root, 10901, &[CHOICES]);
    // Cross-cursor negative control on CHOICES: BUY (10777) vs SELL (10901).
    assert!(
        first_mismatch(
            &frame_rgb(&root_buy),
            &reference_frame(10901),
            region(CHOICES)
        )
        .unwrap()
        .is_some()
    );
    assert!(
        first_mismatch(
            &frame_rgb(&root_sell),
            &reference_frame(10777),
            region(CHOICES)
        )
        .unwrap()
        .is_some()
    );
    shop.press(Button::Speak);
    skipped_twin.press(Button::Speak);
    shop.check(
        &renderer,
        &mount,
        ShopPage::SellList,
        11025,
        &[CHOICES, SELL],
    );
    shop.press(Button::Speak);
    skipped_twin.press(Button::Speak);
    let sell_confirm = shop.check(
        &renderer,
        &mount,
        ShopPage::SellConfirm,
        11173,
        &[CHOICES, SELL, CONFIRM],
    );
    assert_eq!(
        skipped_twin.render(&renderer, &mount),
        sell_confirm,
        "skipped intermediate renders must match every-page renders identically"
    );
    shop.check_cursor_negative(
        &renderer,
        &mount,
        11173,
        CONFIRM,
        &[PURSE, PORTRAIT, SELL],
        false,
    );
    eprintln!(
        "all nine observed Renderer::render_field Piata shop and inn window comparisons matched exactly"
    );
}
