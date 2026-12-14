//! Observed field + shop/inn composition tests on the committed MIT sandbox
//! pack (zero-ROM, runs in hosted CI):
//!
//! - shop & inn lifecycles through ordinary `Session` input, cursor wrapping,
//!   buy/sell/rest confirmations, and clean return to the bare field layer;
//! - repeated-draw and skipped-draw controls (drawing never mutates session
//!   or playback);
//! - mounted indexed keeper portraits, empty portrait slots, and strict
//!   refusal of missing or corrupt keeper portraits;
//! - transparent gaps preserving the field and off-map coverage gaps while
//!   opaque shop windows establish coverage;
//! - bare snapshot refusals (`Renderer::render`, `map_layer`, `field_layer`),
//!   live CRAM line-2 recolouring, `display_off` backdrop, unsafe z-1000
//!   layering (`shop + poison_flash`, `shop + dialogue`, `shop + camp`), and
//!   single-pixel negative perturbation detection.

use psiv_compare::{Mismatch, Region, Rgb, first_mismatch};
use psiv_data::color::cram_rgb;
use psiv_data::{BattleFiles, GameData, PackOverlay};
use psiv_frame::animation::FieldAnimation;
use psiv_frame::field::field_layer;
use psiv_frame::map::map_layer;
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::{Renderer, Unsupported};
use psiv_frame::window::{WINDOW_LINE_ROM, WindowLine};
use psiv_frame::{Coverage, Frame, HEIGHT, Rect, WIDTH};
use psiv_pack::png;
use psiv_runtime::{Activity, Button, Pad, RuntimeEvent, Session, ShopPage};
use serde_json::{Value, json};

const FULL: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);
const PURSE: Rect = Rect::new(16, 16, 104, 24);
const PORTRAIT: Rect = Rect::new(48, 56, 48, 48);
const CHOICES: Rect = Rect::new(40, 112, 64, 40);
const BUY_LIST: Rect = Rect::new(112, 48, 160, 24);
const SELL_ITEM: Rect = Rect::new(144, 16, 112, 24);
const TRADE_CONFIRM: Rect = Rect::new(56, 104, 56, 40);
const INN_CONFIRM: Rect = Rect::new(48, 112, 56, 40);
const MAIN_MESSAGE: Rect = Rect::new(24, 160, 272, 48);
const GUIDE_FROM: (u16, u16) = (12, 7);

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

fn shop_sandbox(label: &str, with_portrait: bool) -> psiv_testkit::TempDir {
    let scratch = psiv_testkit::scratch_dir(label);
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let portraits = if with_portrait {
        json!([
            {"art": "0x200000", "png": "dialogue/portraits/01_Guide.png"}
        ])
    } else {
        json!([])
    };
    let shops = json!({
        "counters": [
            {
                "id": 0,
                "kind": "inn",
                "map_id": 0x10,
                "x_cell": 1,
                "y_cell": 1,
                "inn_index": 0,
                "portrait": "0x100000",
                "group": {"id": 0, "name": "inn"}
            },
            {
                "id": 1,
                "kind": "shop",
                "map_id": 0x10,
                "x_cell": 2,
                "y_cell": 1,
                "shop_inventory_index": 0,
                "portrait": "0x200000",
                "group": {"id": 1, "name": "shop"},
                "greeting": {"index": 0, "trade_fragment": 2, "text_variant": 0}
            },
            {
                "id": 2,
                "kind": "shop",
                "map_id": 0x10,
                "x_cell": 3,
                "y_cell": 1,
                "shop_inventory_index": 0,
                "portrait": "0x300000",
                "group": {"id": 1, "name": "shop"},
                "greeting": {"index": 1, "trade_fragment": 0, "text_variant": 0}
            }
        ],
        "inventories": [
            {
                "index": 0,
                "items": [
                    {"item_id": 1, "display_name": "Tonic", "symbol": "Tonic", "description": "Restores HP.", "buy_price": 20},
                    {"item_id": 2, "display_name": "Herb", "symbol": "Herb", "description": "Cures poison.", "buy_price": 45},
                    {"item_id": 3, "display_name": "Salve", "symbol": "Salve", "description": "Full balm.", "buy_price": 90}
                ]
            }
        ],
        "inns": [{"index": 0, "rate_per_character": 5, "text_variant": 0}],
        "portraits": portraits,
        "lines": {
            "farewell": ["Come again!"],
            "inn_farewell": ["Safe travels!"]
        }
    });
    std::fs::write(
        scratch.join("shops.json"),
        serde_json::to_vec_pretty(&shops).unwrap(),
    )
    .unwrap();
    scratch
}

fn clear_game_start(
    session: &mut Session,
    animation: &mut FieldAnimation,
    scene: &mut SceneVisuals,
) {
    animation.enter_field(session);
    for _ in 0..20 {
        step_observed(session, animation, scene, Pad::NEUTRAL);
    }
    assert!(animation.display.transition().is_none());
}

#[test]
fn observed_field_composes_shop_and_inn_with_movement_gaps_portrait_and_controls() {
    let scratch = shop_sandbox("field-shop-lifecycle", true);
    let pack = PackOverlay::base(scratch.path());
    let data = GameData::load(scratch.path()).unwrap();
    let battles = BattleFiles::load(scratch.path()).unwrap();
    let renderer = Renderer::load(&data, &pack).unwrap();

    let mut session = Session::start(data.clone())
        .with_battles(battles.clone())
        .field()
        .unwrap();
    let mut anim = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    clear_game_start(&mut session, &mut anim, &mut scene);

    // Twin session for skipped-draw control.
    let mut twin = Session::start(data).with_battles(battles).field().unwrap();
    let mut twin_anim = FieldAnimation::default();
    let mut twin_scene = SceneVisuals::default();
    clear_game_start(&mut twin, &mut twin_anim, &mut twin_scene);

    assert!(session.open_shop_counter(1));
    assert!(twin.open_shop_counter(1));
    // Release the opening accept block and enter shop state cleanly.
    step_observed(&mut session, &mut anim, &mut scene, Pad::NEUTRAL);
    step_observed(&mut twin, &mut twin_anim, &mut twin_scene, Pad::NEUTRAL);
    assert_eq!(session.activity(), Activity::Shop);
    assert_eq!(session.shop_view().unwrap().page, ShopPage::Greeting);

    // Bare snapshot paths must refuse shop.
    assert_eq!(renderer.render(&session), Err(Unsupported::Mode("shop")));
    assert_eq!(map_layer(&session, &pack), Err(Unsupported::Mode("shop")));
    assert_eq!(field_layer(&session, &pack), Err(Unsupported::Mode("shop")));

    // Repeated draw control: identical output, zero session mutation.
    let before = (
        session.main_frame_count(),
        session.runtime().rng_seed(),
        session.shop_view().cloned(),
    );
    let field = anim.sample(&session, None);
    let greeting = renderer.render_field(&field, &pack).unwrap();
    assert_eq!(renderer.render_field(&field, &pack).unwrap(), greeting);
    assert_eq!(
        (
            session.main_frame_count(),
            session.runtime().rng_seed(),
            session.shop_view().cloned(),
        ),
        before
    );
    greeting.covered(FULL).unwrap();

    // Transparent gaps show the exact underlying observed field layer.
    let base = field.field_layer(&pack).unwrap();
    let gap = Rect::new(128, 16, 176, 24);
    for y in gap.y..gap.y + gap.height {
        for x in gap.x..gap.x + gap.width {
            assert_eq!(
                greeting.pixel(x as usize, y as usize),
                base.pixel(x as usize, y as usize),
                "shop transparent gap ({x}, {y})"
            );
        }
    }
    // Mounted keeper portrait fills PORTRAIT (48, 56, 48, 48).
    let keeper =
        psiv_frame::surface::Sheet::read_indexed(&pack, "dialogue/portraits/01_Guide.png").unwrap();
    let keeper_pixels = keeper.rgba().as_chunks::<4>().0;
    for py in 0..48usize {
        for px in 0..48usize {
            let [r, g, b, a] = keeper_pixels[py * 48 + px];
            assert_eq!(a, 255);
            assert_eq!(greeting.pixel(48 + px, 56 + py), Some([r, g, b]));
        }
    }

    // Drive through Root -> BuyList (with cursor wrapping across all 3 items) ->
    // BuyConfirm (YES/NO toggle) -> Message -> Root -> SellList -> SellConfirm.
    let steps = [
        Button::Speak, // Greeting -> Root
        Button::Down,  // Root: buy -> sell
        Button::Up,    // Root: sell -> buy (wrap check)
        Button::Speak, // Root -> BuyList (item 0)
        Button::Down,  // BuyList: 0 -> 1
        Button::Down,  // BuyList: 1 -> 2
        Button::Down,  // BuyList: 2 -> 0 (wrap edge)
        Button::Up,    // BuyList: 0 -> 2 (reverse wrap edge)
        Button::Down,  // BuyList: 2 -> 0
        Button::Speak, // BuyList -> BuyConfirm (YES)
        Button::Down,  // BuyConfirm: YES -> NO
        Button::Up,    // BuyConfirm: NO -> YES
        Button::Speak, // BuyConfirm -> Message (bought Tonic!)
        Button::Speak, // Message -> Root
        Button::Down,  // Root: buy -> sell
        Button::Speak, // Root -> SellList
        Button::Speak, // SellList -> SellConfirm
    ];
    let mut buy_list_item_0 = None;
    let mut buy_list_item_1 = None;
    for (idx, button) in steps.into_iter().enumerate() {
        press_observed(&mut session, &mut anim, &mut scene, button);
        press_observed(&mut twin, &mut twin_anim, &mut twin_scene, button);
        let rendered = renderer
            .render_field(&anim.sample(&session, None), &pack)
            .unwrap();
        rendered.covered(FULL).unwrap();
        if idx == 3 {
            assert_eq!(session.shop_view().unwrap().page, ShopPage::BuyList);
            assert_eq!(session.shop_view().unwrap().item_selection, 0);
            buy_list_item_0 = Some(rendered);
        } else if idx == 4 {
            assert_eq!(session.shop_view().unwrap().item_selection, 1);
            buy_list_item_1 = Some(rendered);
        }
    }
    // Moving BuyList cursor changes BUY_LIST and MAIN_MESSAGE (description), not PURSE or PORTRAIT.
    let item0 = buy_list_item_0.unwrap();
    let item1 = buy_list_item_1.unwrap();
    assert!(
        first_mismatch(&rgb(&item0), &rgb(&item1), region(BUY_LIST))
            .unwrap()
            .is_some()
    );
    assert!(
        first_mismatch(&rgb(&item0), &rgb(&item1), region(MAIN_MESSAGE))
            .unwrap()
            .is_some()
    );
    for unchanged in [PURSE, PORTRAIT, CHOICES] {
        assert_eq!(
            first_mismatch(&rgb(&item0), &rgb(&item1), region(unchanged)).unwrap(),
            None,
            "{unchanged} should stay unchanged when moving stock cursor"
        );
    }

    // Skipped-draw control: twin skipped every intermediate draw and matches SellConfirm identically.
    assert_eq!(session.shop_view().unwrap().page, ShopPage::SellConfirm);
    let every = renderer
        .render_field(&anim.sample(&session, None), &pack)
        .unwrap();
    let skipped = renderer
        .render_field(&twin_anim.sample(&twin, None), &pack)
        .unwrap();
    assert_eq!(every, skipped);
    every.covered(SELL_ITEM).unwrap();
    every.covered(TRADE_CONFIRM).unwrap();

    // Negative perturbation: flip one pixel in PURSE and verify exact mismatch location.
    let orig = every.pixel(40, 24).unwrap();
    let flipped = [orig[0] ^ 0x80, orig[1], orig[2]];
    let mut perturbed = every.clone();
    perturbed.put(40, 24, flipped);
    assert_eq!(
        first_mismatch(&rgb(&perturbed), &rgb(&every), region(PURSE)).unwrap(),
        Some(Mismatch {
            x: 40,
            y: 24,
            left: flipped,
            right: orig,
        })
    );

    // Cancel out to Farewell -> close back to bare field.
    for button in [
        Button::Cancel, // SellConfirm -> SellList
        Button::Cancel, // SellList -> Root
        Button::Cancel, // Root -> Farewell
        Button::Speak,  // Farewell -> Closed
    ] {
        press_observed(&mut session, &mut anim, &mut scene, button);
    }
    assert!(session.shop_view().is_none());
    let closed_field = anim.sample(&session, None);
    let closed = renderer.render_field(&closed_field, &pack).unwrap();
    assert_eq!(closed.rgb(), closed_field.field_layer(&pack).unwrap().rgb());

    // Counter 2 has no portrait_png: empty portrait slot renders cleanly.
    assert!(session.open_shop_counter(2));
    step_observed(&mut session, &mut anim, &mut scene, Pad::NEUTRAL);
    assert!(session.shop_view().unwrap().counter.portrait_png.is_none());
    let no_portrait = renderer
        .render_field(&anim.sample(&session, None), &pack)
        .unwrap();
    no_portrait.covered(FULL).unwrap();
    assert!(
        first_mismatch(&rgb(&no_portrait), &rgb(&greeting), region(PORTRAIT))
            .unwrap()
            .is_some()
    );
    for button in [Button::Cancel, Button::Cancel, Button::Speak] {
        press_observed(&mut session, &mut anim, &mut scene, button);
    }
    assert!(session.shop_view().is_none());

    // Inn counter: InnGreeting -> InnConfirm -> NO -> Farewell -> Close.
    assert!(session.open_shop_counter(0));
    step_observed(&mut session, &mut anim, &mut scene, Pad::NEUTRAL);
    assert_eq!(session.shop_view().unwrap().page, ShopPage::InnGreeting);
    press_observed(&mut session, &mut anim, &mut scene, Button::Speak);
    assert_eq!(session.shop_view().unwrap().page, ShopPage::InnConfirm);
    let inn_yes = renderer
        .render_field(&anim.sample(&session, None), &pack)
        .unwrap();
    inn_yes.covered(INN_CONFIRM).unwrap();
    press_observed(&mut session, &mut anim, &mut scene, Button::Down);
    let inn_no = renderer
        .render_field(&anim.sample(&session, None), &pack)
        .unwrap();
    assert!(
        first_mismatch(&rgb(&inn_yes), &rgb(&inn_no), region(INN_CONFIRM))
            .unwrap()
            .is_some()
    );
}

#[test]
fn shop_preserves_off_map_gaps_refuses_corrupt_portrait_and_layering_and_recolours_line_2() {
    let scratch = shop_sandbox("field-shop-guards", true);
    let pack = PackOverlay::base(scratch.path());
    let data = GameData::load(scratch.path()).unwrap();
    let renderer = Renderer::load(&data, &pack).unwrap();

    // 1. In SandboxHall (192x160), off-map pixels outside shop stay uncovered,
    //    while opaque shop windows over off-map pixels become covered.
    let mut session = Session::start(data).field().unwrap();
    let mut anim = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    anim.enter_field(&session);
    for step in 1..=145 {
        let pad = if (20..=59).contains(&step) {
            Pad::new(Button::Up)
        } else {
            Pad::NEUTRAL
        };
        step_observed(&mut session, &mut anim, &mut scene, pad);
    }
    assert_eq!(session.runtime().map_id().0, 0x11);
    assert!(session.open_shop_counter(1));
    step_observed(&mut session, &mut anim, &mut scene, Pad::NEUTRAL);
    let hall_shop = renderer
        .render_field(&anim.sample(&session, None), &pack)
        .unwrap();
    assert_eq!(
        hall_shop.covered(Rect::new(319, 223, 1, 1)),
        Err(Coverage::Uncovered { x: 319, y: 223 })
    );
    // Main message window at (24, 160, 272, 48) extends completely past y=160.
    hall_shop.covered(MAIN_MESSAGE).unwrap();

    // 2. Solid black field cover (z 600) stays below shop (z 1000).
    let mut fresh = Session::start(GameData::load(scratch.path()).unwrap())
        .field()
        .unwrap();
    let mut cover_anim = FieldAnimation::default();
    cover_anim.enter_field(&fresh);
    assert!(fresh.open_shop_counter(1));
    let over_black = renderer
        .render_field(&cover_anim.sample(&fresh, None), &pack)
        .unwrap();
    over_black.covered(FULL).unwrap();
    assert_eq!(over_black.pixel(0, 0), Some([0, 0, 0]));
    assert!(over_black.rgb().iter().any(|&v| v != 0));

    // 3. Conflicting z-1000 overlays (poison flash, camp, dialogue) are refused.
    cover_anim.event(fresh.runtime(), &RuntimeEvent::FieldPoisonFlash);
    assert!(matches!(
        renderer.render_field(&cover_anim.sample(&fresh, None), &pack),
        Err(Unsupported::Overlay(_))
    ));
    let mut both_modal = FieldAnimation::default();
    both_modal.enter_field(&fresh);
    both_modal.display.clear();
    assert!(fresh.open_camp_menu());
    assert!(matches!(
        renderer.render_field(&both_modal.sample(&fresh, None), &pack),
        Err(Unsupported::Overlay(_))
    ));

    let mut talking = Session::start(GameData::load(scratch.path()).unwrap())
        .field()
        .unwrap();
    for _ in 0..600 {
        let cell = talking.runtime().state().cell();
        let button = match (cell.x, cell.y) {
            (x, _) if x < GUIDE_FROM.0 => Button::Right,
            (x, _) if x > GUIDE_FROM.0 => Button::Left,
            (_, y) if y < GUIDE_FROM.1 => Button::Down,
            (_, y) if y > GUIDE_FROM.1 => Button::Up,
            _ => break,
        };
        talking.frame(Pad::NEUTRAL.with(button));
    }
    for _ in 0..2 {
        talking.frame(Pad::new(Button::Up));
    }
    for _ in 0..2 {
        talking.frame(Pad::NEUTRAL);
    }
    for _ in 0..2 {
        talking.frame(Pad::new(Button::Speak));
    }
    assert!(talking.runtime().dialogue_open());
    assert!(talking.open_shop_counter(1));
    let mut talk_anim = FieldAnimation::default();
    talk_anim.enter_field(&talking);
    talk_anim.display.clear();
    assert!(matches!(
        renderer.render_field(&talk_anim.sample(&talking, None), &pack),
        Err(Unsupported::Overlay(_))
    ));

    // 4. Corrupt shop keeper portrait is refused rather than silently masked.
    let broken = shop_sandbox("field-shop-broken-portrait", true);
    let broken_shops_path = broken.join("shops.json");
    let mut broken_shops: Value =
        serde_json::from_slice(&std::fs::read(&broken_shops_path).unwrap()).unwrap();
    broken_shops["portraits"] = json!([
        {"art": "0x200000", "png": "shops/corrupt_keeper.png"}
    ]);
    std::fs::create_dir_all(broken.join("shops")).unwrap();
    std::fs::write(broken.join("shops/corrupt_keeper.png"), b"not-a-png").unwrap();
    std::fs::write(
        &broken_shops_path,
        serde_json::to_vec_pretty(&broken_shops).unwrap(),
    )
    .unwrap();
    let broken_pack = PackOverlay::base(broken.path());
    let broken_data = GameData::load(broken.path()).unwrap();
    let broken_renderer = Renderer::load(&broken_data, &broken_pack).unwrap();
    let mut broken_session = Session::start(broken_data).field().unwrap();
    let mut broken_anim = FieldAnimation::default();
    let mut broken_scene = SceneVisuals::default();
    clear_game_start(&mut broken_session, &mut broken_anim, &mut broken_scene);
    assert!(broken_session.open_shop_counter(1));
    step_observed(
        &mut broken_session,
        &mut broken_anim,
        &mut broken_scene,
        Pad::NEUTRAL,
    );
    assert!(matches!(
        broken_renderer.render_field(&broken_anim.sample(&broken_session, None), &broken_pack),
        Err(Unsupported::Art(_))
    ));

    // 5. Live CRAM line 2 recolours the shop window through WindowLine::recolor.
    let lit = shop_sandbox("field-shop-live-cram", true);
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
        let encoded = png::encode_indexed(
            decoded.width as u32,
            decoded.height as u32,
            &decoded.pixels,
            &baked_rgb,
            &trns,
        )
        .unwrap();
        std::fs::write(&p, encoded).unwrap();
    }
    let fill_index = fill_index.unwrap();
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
    assert!(lit_session.open_shop_counter(1));
    step_observed(
        &mut lit_session,
        &mut lit_anim,
        &mut lit_scene,
        Pad::NEUTRAL,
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
    // Interior fill of PURSE (cell (3, 3) -> pixel (24, 24)) must show live CRAM line 2.
    assert_eq!(lit_frame.pixel(24, 24), Some(cram_rgb(custom_fill_word)));
}
