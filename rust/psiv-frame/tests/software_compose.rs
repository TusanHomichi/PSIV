//! Zero-ROM independent whole-frame composition tests for
//! [`psiv_frame::software::Renderer::compose_frame`] through
//! [`psiv_frame::presenter::PresentationState`] and [`RenderCaches`] (#886).
//!
//! Exercises ordering, opacity, palette, history, skipped/repeated draws,
//! reset/reload/overlay invalidation, accessibility style render-time
//! invariance and strict refusals for unknown/undecoded surfaces against
//! synthetic art and the committed MIT sandbox pack (`packs/sandbox/`).

#[path = "support/png.rs"]
mod raw_png;

use std::cell::RefCell;
use std::collections::BTreeMap;

use psiv_core::{PresentationOp, SceneOp};
use psiv_data::color::cram_rgb;
use psiv_data::{BattleFiles, GameData, PackOverlay, parse_scene_script};
use psiv_frame::battle::art::Pictures;
use psiv_frame::battle::stage::Stage;
use psiv_frame::display::{
    PresentationStyle, cram_transition_color, poison_flash_color, red_flash_color,
};
use psiv_frame::presenter::PresentationState;
use psiv_frame::software::{RenderCaches, RenderOptions, Renderer, Unsupported};
use psiv_frame::surface::Sheet;
use psiv_frame::{Coverage, HEIGHT, Rect, WIDTH};
use psiv_pack::png;
use psiv_runtime::{
    Button, DialogueAction, DialogueSignal, Frame as RuntimeFrame, FrameMode, Pad, RuntimeEvent,
    Session,
};
use serde_json::json;

const FULL: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);

struct SandboxPictures {
    overlay: PackOverlay,
    diagnostics: RefCell<Vec<String>>,
}

impl SandboxPictures {
    fn new(overlay: PackOverlay) -> Self {
        Self {
            overlay,
            diagnostics: RefCell::new(Vec::new()),
        }
    }
}

impl Pictures for SandboxPictures {
    fn sheet(&self, path: &str) -> Result<Sheet, String> {
        self.overlay.sheet(path)
    }

    fn invalid_art(&self, error: String) -> Result<(), String> {
        self.diagnostics.borrow_mut().push(error);
        Ok(())
    }

    fn unknown_colour(&self, path: &str) -> Result<(), String> {
        self.diagnostics
            .borrow_mut()
            .push(format!("unknown_colour:{path}"));
        Ok(())
    }
}

fn indexed_png_with_trns(
    width: u32,
    height: u32,
    pixels: &[u8],
    palette: &[[u8; 3]],
    trns: &[u8],
) -> Vec<u8> {
    let plte: Vec<u8> = palette.iter().flat_map(|c| *c).collect();
    raw_png::RawPng {
        width,
        height,
        depth: 8,
        colour: 3,
        plte: Some(&plte),
        trns: Some(trns),
        pixels,
    }
    .encode()
}

fn solid_indexed_png(width: u32, height: u32, index: u8, color: [u8; 3]) -> Vec<u8> {
    let mut palette = vec![[0, 0, 0]; 16];
    palette[usize::from(index)] = color;
    let pixels = vec![index; (width * height) as usize];
    png::encode_indexed(width, height, &pixels, &palette, &[0]).expect("indexed PNG encodes")
}

fn rect_indexed_png(
    width: u32,
    height: u32,
    fill: Rect,
    index: u8,
    color: [u8; 3],
    alpha: u8,
) -> Vec<u8> {
    let mut palette = vec![[0, 0, 0]; 16];
    palette[usize::from(index)] = color;
    let mut trns = vec![255u8; 16];
    trns[0] = 0;
    trns[usize::from(index)] = alpha;
    let mut pixels = vec![0u8; (width * height) as usize];
    for y in 0..height as i32 {
        for x in 0..width as i32 {
            if x >= fill.x && x < fill.x + fill.width && y >= fill.y && y < fill.y + fill.height {
                pixels[y as usize * width as usize + x as usize] = index;
            }
        }
    }
    indexed_png_with_trns(width, height, &pixels, &palette, &trns)
}

fn observe_synthetic_frame(
    state: &mut PresentationState,
    session: &Session,
    assets: &SandboxPictures,
    mut frame: RuntimeFrame,
) {
    frame.session_stamp = Some(session.state_stamp());
    let token = state.begin_tick(Some(session.activity()));
    let _ = state.observe_frame(token, session, frame, assets);
}

fn send_scene_ops(
    state: &mut PresentationState,
    session: &Session,
    assets: &SandboxPictures,
    ops: Vec<SceneOp>,
) {
    let events = ops
        .into_iter()
        .map(|op| RuntimeEvent::ScenePresentation {
            op,
            panel_dialogue_mode: false,
        })
        .collect();
    observe_synthetic_frame(
        state,
        session,
        assets,
        RuntimeFrame {
            mode: FrameMode::Field,
            events,
            ..RuntimeFrame::default()
        },
    );
}

fn blend_u8(dst: [u8; 3], src: [u8; 4]) -> [u8; 3] {
    let a = u16::from(src[3]);
    let inv = 255 - a;
    [0, 1, 2].map(|c| ((u16::from(src[c]) * a + u16::from(dst[c]) * inv + 127) / 255) as u8)
}

fn f32_rgba_to_u8(color: [f32; 4]) -> [u8; 4] {
    color.map(|c| (c * 255.0).round().clamp(0.0, 255.0) as u8)
}

/// Prepares an editable sandbox pack with synthetic panels, a plane-A picture,
/// an opening background, a shopkeeper portrait, and an optional live CRAM
/// shadow on the town map.
fn build_synthetic_pack(live_cram: bool) -> psiv_testkit::TempDir {
    let scratch = psiv_testkit::scratch_dir("compose-synth");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let pres = scratch.join("presentation");
    std::fs::create_dir_all(&pres).unwrap();

    // Panel 1: opaque band covering (10..90, 10..50) in panel index 2 (line 0, colour 1).
    let panel1 = rect_indexed_png(
        WIDTH as u32,
        HEIGHT as u32,
        Rect::new(10, 10, 80, 40),
        2,
        [200, 40, 40],
        255,
    );
    std::fs::write(pres.join("panel_1.png"), panel1).unwrap();

    // Panel 2: opaque band covering (40..120, 20..60) in panel index 3 (line 1, colour 2).
    let panel2 = rect_indexed_png(
        WIDTH as u32,
        HEIGHT as u32,
        Rect::new(40, 20, 80, 40),
        3,
        [40, 200, 40],
        255,
    );
    std::fs::write(pres.join("panel_2.png"), panel2).unwrap();

    // Panel 3: translucent band covering (0..60, 0..30) with alpha 128.
    let panel3 = rect_indexed_png(
        WIDTH as u32,
        HEIGHT as u32,
        Rect::new(0, 0, 60, 30),
        2,
        [0, 120, 240],
        128,
    );
    std::fs::write(pres.join("panel_3.png"), panel3).unwrap();

    // Plane-A scene picture: 64x64 solid blue at (16, 16).
    std::fs::write(
        pres.join("pic_a.png"),
        solid_indexed_png(64, 64, 1, [30, 80, 220]),
    )
    .unwrap();

    // Opening background: 16x16 tiled olive band.
    std::fs::write(
        pres.join("opening_background.png"),
        solid_indexed_png(16, 16, 1, [90, 120, 50]),
    )
    .unwrap();

    // Shopkeeper portrait for SceneWindow: 16x16 magenta square.
    std::fs::write(
        pres.join("portrait_2.png"),
        solid_indexed_png(16, 16, 1, [220, 30, 200]),
    )
    .unwrap();

    let hex_palette =
        |words: &[u16; 16]| -> String { words.iter().map(|w| format!("{w:04X}")).collect() };
    let mut pal1 = [0x0000u16; 16];
    pal1[0] = 0x0444;
    pal1[1] = 0x000E;
    let mut pal2 = [0x0000u16; 16];
    pal2[2] = 0x00E0;
    let mut pal4 = [0x0000u16; 16];
    pal4[0] = 0x0888;
    pal4[1] = 0x00EE;

    // Panel 4: transparent 320x224 panel whose palette_a perturbs CRAM line 0.
    let panel4 = rect_indexed_png(
        WIDTH as u32,
        HEIGHT as u32,
        Rect::new(0, 0, 0, 0),
        1,
        [0, 0, 0],
        255,
    );
    std::fs::write(pres.join("panel_4.png"), panel4).unwrap();

    let manifest = json!({
        "opening_background": { "screen_y": 40 },
        "palettes": [
            { "rom_addr": "0x00100000", "words": 16, "raw_hex": hex_palette(&pal1) },
            { "rom_addr": "0x00100020", "words": 16, "raw_hex": hex_palette(&pal2) },
            { "rom_addr": "0x00100040", "words": 16, "raw_hex": hex_palette(&pal4) }
        ],
        "panels": [
            {
                "id": 1,
                "png": "presentation/panel_1.png",
                "art_tile_a": 0,
                "art_tile_b": 65535,
                "palette_a": "0x00100000"
            },
            {
                "id": 2,
                "png": "presentation/panel_2.png",
                "art_tile_a": 0x2000,
                "art_tile_b": 65535,
                "palette_a": "0x00100020"
            },
            {
                "id": 3,
                "png": "presentation/panel_3.png",
                "art_tile_a": 0,
                "art_tile_b": 65535,
                "palette_a": "0x00100000"
            },
            {
                "id": 4,
                "png": "presentation/panel_4.png",
                "art_tile_a": 0,
                "art_tile_b": 65535,
                "palette_a": "0x00100040"
            }
        ],
        "scene_pictures": [
            {
                "source_rom_addr": "0x00123400",
                "art": "0x00120000",
                "art_tile": 256,
                "screen_x": 16,
                "screen_y": 16,
                "png": "presentation/pic_a.png"
            }
        ],
        "portraits": [
            { "id": "shopkeeper_2", "png": "presentation/portrait_2.png" }
        ],
        "temporary_objects": []
    });
    std::fs::write(
        pres.join("panels.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    if live_cram {
        let mut words = vec![0x0000u16; 64];
        words[0] = 0x0222; // backdrop
        words[1] = 0x000E; // line 0 index 1 -> red
        words[18] = 0x00E0; // line 1 index 2 -> green
        words[33] = 0x0E00; // line 2 index 1 -> blue
        words[47] = 0x0EEE; // line 2 index 15 -> white
        let map_path = scratch.join("maps/010_SandboxTown.json");
        let mut map: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&map_path).unwrap()).unwrap();
        map["map_update_palette"] = json!(words);
        std::fs::write(&map_path, serde_json::to_vec_pretty(&map).unwrap()).unwrap();
    }

    // Ensure dialogue tree 0 carries a synthetic ROM address so RunText2
    // `SetDialogueTree` + `DrawTextToPlane` resolves cleanly on the sandbox.
    let trees_path = scratch.join("dialogue/trees.json");
    let mut trees: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&trees_path).unwrap()).unwrap();
    if let Some(first) = trees["trees"]
        .as_array_mut()
        .and_then(|arr| arr.first_mut())
    {
        first["rom_offset"] = json!("0x00150000");
    }
    std::fs::write(&trees_path, serde_json::to_vec_pretty(&trees).unwrap()).unwrap();

    scratch
}

fn load_host(
    pack_root: &std::path::Path,
    enable_battles: bool,
    mod_scenes: BTreeMap<u16, psiv_data::DataSceneProgram>,
) -> (
    PackOverlay,
    SandboxPictures,
    Session,
    Renderer,
    RenderCaches,
    PresentationState,
) {
    let overlay = PackOverlay::base(pack_root);
    let data = GameData::load(pack_root).expect("pack data loads");
    let renderer = Renderer::load(&data, &overlay).expect("renderer loads");
    let caches = RenderCaches::load(&data, &overlay).expect("caches load");
    let mut start = Session::start(data);
    if !mod_scenes.is_empty() {
        start = start.with_mod_scenes(mod_scenes);
    }
    let mut session = start.field().expect("field boots");
    let assets = SandboxPictures::new(overlay.clone());
    let mut state = PresentationState::default();
    assert!(state.configure_manifest(&overlay).is_empty());
    if enable_battles {
        let files = BattleFiles::load_overlay(&overlay).expect("battle files load");
        session.enable_battles(&files).expect("battles enable");
        let command_art =
            psiv_data::CommandUiArt::load_overlay(&overlay).expect("command art loads");
        let stage = Stage::load_with(
            &overlay,
            &assets,
            session.runtime().dialogue_pack(),
            &command_art,
        )
        .expect("stage loads");
        state.set_stage(stage);
    }
    (overlay, assets, session, renderer, caches, state)
}

#[path = "software_compose/freshness.rs"]
mod freshness;
#[path = "software_compose/history.rs"]
mod history;
#[path = "software_compose/layers.rs"]
mod layers;
#[path = "software_compose/palette.rs"]
mod palette;
