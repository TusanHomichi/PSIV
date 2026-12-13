use psiv_data::CommandUiArt;

/// The pack's command art is what the cartridge's VRAM holds: every tile
/// of `battle/art/command_ui.json` equals the 32 bytes the oracle's VDP
/// dump has at that tile (`oracle/states/battle_command_idle_vdp_25000.json`,
/// tape 07 frame 25000, taken with the battle loaded). A missing local
/// pack or oracle state skips; an existing but stale pack fails.
#[test]
fn command_art_matches_the_oracle_vram() {
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        return;
    };
    let root = psiv_testkit::repo_root();
    let art = CommandUiArt::load(&pack).expect("existing command art pack must load");
    let state = root.join("oracle/states/battle_command_idle_vdp_25000.json");
    if !state.try_exists().expect("check VDP state path") {
        eprintln!("oracle state not present, skipping");
        return;
    }
    let text = std::fs::read_to_string(&state).expect("existing VDP state must be readable");
    let json: serde_json::Value = serde_json::from_str(&text).expect("state parses");
    let hex = json["regions"]["vdp_vram"]["bytes_hex"]
        .as_str()
        .expect("a VRAM receipt");
    let vram: Vec<u8> = (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).expect("hex"))
        .collect();
    assert_eq!(art.tile_count, 38);
    let cram = json["regions"]["cram"]["bytes_hex"]
        .as_str()
        .expect("a CRAM receipt");
    let cram: Vec<u8> = (0..cram.len() / 2)
        .map(|i| u8::from_str_radix(&cram[i * 2..i * 2 + 2], 16).expect("hex"))
        .collect();
    assert_eq!(art.palette_line_3.len(), 15);
    for (index, word) in art.palette_line_3.iter().enumerate() {
        let at = 0x62 + index * 2;
        assert_eq!(*word, u16::from_be_bytes([cram[at], cram[at + 1]]));
    }
    for tile in &art.tiles {
        let pixels = tile.pixels().expect("well-formed tile");
        let at = usize::from(tile.vram_tile) * 32;
        for (y, row) in pixels.iter().enumerate() {
            for (pair, indices) in row.chunks(2).enumerate() {
                assert_eq!(
                    vram[at + y * 4 + pair],
                    indices[0] << 4 | indices[1],
                    "tile ${:X} row {y}",
                    tile.vram_tile
                );
            }
        }
    }
}

use kit_oracle::FrameReceipt;
use psiv_compare::{Region, Rgb, first_mismatch, read_rgb, region_rmse};
use psiv_data::{DamageDigitArt, GameData, PackOverlay};
use psiv_frame::battle::{
    Art, BattleChrome, CommandTiles, Pictures, art::BattleArt, geometry::enemy_sprite_origin,
    setup::command_idle_fixture,
};
use psiv_frame::surface::{Sheet, Surface};
use psiv_frame::{HEIGHT, Layer, Rect, WIDTH};

// Independent rectangles from the decoded plane at tape 07, frame 25000.
// Pixel ownership is checked separately from the contents of the lower stage.
const NAME: Rect = Rect::new(16, 8, 96, 24);
const COMMAND: Rect = Rect::new(24, 40, 64, 56);
const STATUS: Rect = Rect::new(16, 168, 288, 48);

fn region(rect: Rect) -> Region {
    Region {
        x: rect.x as usize,
        y: rect.y as usize,
        width: rect.width as usize,
        height: rect.height as usize,
    }
}

fn as_rgb(plane: &Layer) -> Rgb {
    Rgb {
        width: WIDTH,
        height: HEIGHT,
        pixels: plane.rgb().to_vec(),
    }
}

fn reference() -> Option<Rgb> {
    let path = psiv_testkit::repo_root().join("oracle/frames/frame_25000.png");
    if !path.try_exists().unwrap() {
        eprintln!("no local frame 25000, skipping the command-idle comparison");
        return None;
    }
    let bytes = std::fs::read(path).expect("existing frame must be readable");
    assert_eq!(
        kit_oracle::sha256(&bytes),
        "761fb241a2360d222fdf1538be1af89b7bfb9cd09376a6157733fd8f71e773c4"
    );
    let rgb = read_rgb(&bytes).unwrap();
    assert_eq!((rgb.width, rgb.height), (WIDTH, HEIGHT));
    let pin = FrameReceipt::from_digest(
        25000,
        WIDTH,
        HEIGHT,
        "a4c865c217887c05be6b68ffbfbc67780338039bf3ba376444af0e72ac05643f".into(),
    )
    .unwrap();
    rgb.verify_frame(25000, &pin)
        .expect("the full RGB frame matches");
    Some(rgb)
}

#[test]
fn command_idle_uses_the_uploaded_plane_and_matches_its_three_windows() {
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        return;
    };
    let Some(oracle) = reference() else {
        return;
    };
    let data = GameData::load(&pack).unwrap();
    let set = data.dialogue().unwrap();
    let overlay = PackOverlay::base(&pack);
    let art = BattleArt::load(&overlay).unwrap();
    let commands = CommandTiles::new(&CommandUiArt::load_overlay(&overlay).unwrap()).unwrap();
    let pictures = Pictures {
        strip: Sheet::read_indexed(&overlay, &set.window.png).unwrap(),
        font: Sheet::read_indexed(&overlay, "dialogue/menu_font.png").unwrap(),
        damage: DamageDigitArt::load_overlay(&overlay).unwrap(),
    };
    let chrome = BattleChrome::on_foot(&pictures, &set, &art.window_lines()).unwrap();
    let (setup, mut view) = command_idle_fixture(None);
    let anchors = setup
        .enemies
        .iter()
        .map(|e| (e.fighter_id, e.position))
        .collect();
    let list = chrome.draw_list(&view, &anchors);
    assert!(list.unknown_skills.is_empty());
    let mut surface = Surface::default();
    chrome.rasterize(&list, &commands, &mut surface).unwrap();
    let plane = surface.layer();
    let drawn = as_rgb(&plane);
    assert_eq!(
        plane.covered(Rect::new(160, 104, 1, 1)),
        Err(psiv_frame::Coverage::Uncovered { x: 160, y: 104 })
    );
    for rect in [NAME, COMMAND, STATUS] {
        plane
            .covered(rect)
            .unwrap_or_else(|e| panic!("{rect}: {e}"));
        let mismatch = first_mismatch(&drawn, &oracle, region(rect)).unwrap();
        assert_eq!(mismatch, None, "{rect}");
        assert_eq!(region_rmse(&drawn, &oracle, region(rect)).unwrap(), 0.0);
    }
    // A one-channel error inside a window is reported in screen coordinates.
    let (x, y) = (COMMAND.x + 23, COMMAND.y + 16);
    let colour = plane.pixel(x as usize, y as usize).unwrap();
    let mut flipped = colour;
    flipped[0] ^= 1;
    let mut perturbed = plane.clone();
    perturbed.put(x, y, flipped);
    let mismatch = first_mismatch(&as_rgb(&perturbed), &oracle, region(COMMAND))
        .unwrap()
        .expect("one pixel in the command window changed");
    assert_eq!((mismatch.x, mismatch.y), (x as usize, y as usize));
    assert_eq!((mismatch.left, mismatch.right), (flipped, colour));

    view.party[0].hp -= 1;
    let hurt = chrome.draw_list(&view, &anchors);
    chrome.rasterize(&hurt, &commands, &mut surface).unwrap();
    assert!(
        first_mismatch(&as_rgb(&surface.layer()), &oracle, region(STATUS))
            .unwrap()
            .is_some()
    );
    chrome.rasterize(&list, &commands, &mut surface).unwrap();
    assert!(as_rgb(&surface.layer()).pixels == drawn.pixels);
    let mut bad = list;
    let word = bad.blits.last_mut().unwrap();
    word.art = Art::Font(4);
    let expected = *word;
    assert_eq!(
        chrome.rasterize(&bad, &commands, &mut surface),
        Err(expected)
    );
    assert!(surface.rgba().iter().all(|&b| b == 0));
    eprintln!("command-idle windows matched oracle frame 25000 exactly at {WIDTH}x{HEIGHT}");
}

/// Tape 07, frame 25000. The two six-cell squares lie between the command
/// window's right edge and the party row. Compare every pixel, including
/// the background exposed when a replacement tile erases an opaque pixel.
#[test]
fn command_idle_draws_both_independent_enemy_bodies_over_the_selected_background() {
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        return;
    };
    let Some(oracle) = reference() else {
        return;
    };
    let overlay = PackOverlay::base(&pack);
    let art = BattleArt::load(&overlay).unwrap();
    let session = psiv_runtime::Session::start(GameData::load(&pack).unwrap())
        .field()
        .unwrap();
    let (setup, _) = command_idle_fixture(Some(session.runtime()));
    let name = art
        .background_path_by_index(setup.background.unwrap())
        .unwrap();
    let scene = Sheet::read_indexed(&overlay, name).unwrap();
    let mut surface = Surface::default();
    surface
        .blit(&scene, scene.bounds(), scene.bounds())
        .unwrap();
    let rects = [Rect::new(88, 72, 48, 48), Rect::new(184, 72, 48, 48)];
    assert_eq!(setup.enemies.len(), rects.len());
    for (actor, rect) in setup.enemies.iter().zip(rects) {
        let (width, height) = art.enemy_size(actor.enemy_id).unwrap();
        assert_eq!(
            enemy_sprite_origin(actor.position, width, height),
            (rect.x, rect.y)
        );
        let mut body = art
            .enemy_body(
                &overlay,
                actor.enemy_id,
                actor.position,
                setup.enemy_animation_phase_ticks,
            )
            .unwrap();
        let compose = |sheet: &Sheet| {
            let mut shown = surface.clone();
            assert_eq!(sheet.bounds(), Rect::new(0, 0, rect.width, rect.height));
            shown.blit(sheet, sheet.bounds(), rect).unwrap();
            let plane = shown.layer();
            plane.covered(rect).unwrap();
            as_rgb(&plane)
        };
        let observed = |image: &Rgb| first_mismatch(image, &oracle, region(rect)).unwrap();
        assert!(observed(&as_rgb(&surface.layer())).is_some(), "body absent");
        assert!(
            observed(&compose(body.picture())).is_some(),
            "at fixture entry"
        );
        // The tick-200 screenshot is the preceding render, 170 updates
        // after the tick-30 setup. The pack's three clocks are independent.
        for _ in 0..170 {
            body.advance();
        }
        assert_eq!(
            body.clocks().iter().map(|pair| pair.0).collect::<Vec<_>>(),
            [2, 2, 1]
        );
        let rendered = compose(body.picture());
        assert_eq!(observed(&rendered), None, "{rect}");
        assert_eq!(region_rmse(&rendered, &oracle, region(rect)).unwrap(), 0.0);
        let before = body.clocks();
        assert!(rendered.pixels == compose(body.picture()).pixels);
        assert_eq!(body.clocks(), before);
        for (piece, &(frame, _)) in before.iter().enumerate() {
            assert!(body.set_frozen_piece(Some((piece, 0))));
            assert!(
                observed(&compose(body.picture())).is_some(),
                "piece {piece}"
            );
            assert!(body.set_frozen_piece(Some((piece, frame))));
        }
        assert!(!body.set_frozen_piece(None));
        assert_eq!(observed(&compose(body.picture())), None);
        surface
            .blit(body.picture(), body.picture().bounds(), rect)
            .unwrap();
    }
    let final_image = as_rgb(&surface.layer());
    for rect in rects {
        assert_eq!(
            first_mismatch(&final_image, &oracle, region(rect)).unwrap(),
            None
        );
    }
    eprintln!("both 48x48 command-idle bodies matched oracle frame 25000 exactly");
}

/// Check every pixel, including the spaces between the windows, both
/// enemy overlays, all three party bodies and the black lower border.
#[test]
fn the_complete_command_stage_matches_the_recorded_screen() {
    use psiv_frame::battle::stage::Stage;
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        return;
    };
    let Some(oracle) = reference() else {
        return;
    };
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    let dialogue = data.dialogue().unwrap();
    let mut stage = Stage::load(&overlay, &dialogue).unwrap();
    let session = psiv_runtime::Session::start(data).field().unwrap();
    let (setup, mut view) = command_idle_fixture(Some(session.runtime()));
    stage.begin(&overlay, &setup).unwrap();
    let mut surface = Surface::default();
    let full = Rect::new(0, 0, 320, 224);
    let frame = |stage: &Stage, surface: &mut Surface| {
        stage.draw(surface).unwrap();
        let layer = surface.layer();
        layer.covered(full).unwrap();
        as_rgb(&layer)
    };
    let changed = |rgb: &Rgb| {
        first_mismatch(rgb, &oracle, region(full))
            .unwrap()
            .is_some()
    };
    assert!(stage.draw(&mut surface).is_err());
    let sample =
        |view: &psiv_runtime::BattleView, advance_enemy_overlays| psiv_runtime::BattleFrame {
            view: Some(view.clone()),
            advance_enemy_overlays,
            ..psiv_runtime::BattleFrame::default()
        };
    stage.observe(&overlay, sample(&view, false)).unwrap();
    assert!(changed(&frame(&stage, &mut surface)));
    // No intermediate draws. The fixture enters on tick 30 and the
    // tick-200 capture shows the 170 completed updates through tick 199.
    for _ in 0..170 {
        stage.observe(&overlay, sample(&view, true)).unwrap();
    }
    let actual = frame(&stage, &mut surface);
    assert_eq!(
        first_mismatch(&actual, &oracle, region(full)).unwrap(),
        None
    );
    assert_eq!(region_rmse(&actual, &oracle, region(full)).unwrap(), 0.0);
    assert!(!changed(&frame(&stage, &mut surface)));
    stage.observe(&overlay, sample(&view, false)).unwrap();
    assert!(!changed(&frame(&stage, &mut surface)));
    let original = view.shown.clone();
    for missing in &setup.party {
        view.shown = Some(
            setup
                .party
                .iter()
                .filter(|p| p.fighter_id != missing.fighter_id)
                .map(|p| p.fighter_id)
                .collect(),
        );
        stage.observe(&overlay, sample(&view, false)).unwrap();
        assert!(changed(&frame(&stage, &mut surface)));
    }
    view.shown = original;
    stage.observe(&overlay, sample(&view, false)).unwrap();
    assert!(!changed(&frame(&stage, &mut surface)));
    // A malformed cue must neither expose the last accepted picture
    // nor leave its pixels in a reused surface.
    let bad = psiv_runtime::FusionPiece {
        x: 0,
        y: 0,
        frame: 0,
        flipped: false,
    };
    view.fusion = vec![bad; 3];
    assert!(stage.observe(&overlay, sample(&view, false)).is_err());
    assert!(stage.draw(&mut surface).is_err());
    assert!(surface.rgba().iter().all(|byte| *byte == 0));
    view.fusion.clear();
    stage.observe(&overlay, sample(&view, false)).unwrap();
    assert!(!changed(&frame(&stage, &mut surface)));
    eprintln!("matched all 71680 pixels of tape 07 frame 25000");
}
