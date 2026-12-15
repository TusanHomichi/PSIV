//! Zero-ROM tests for [`psiv_frame::stage_plane::StagePlane`],
//! [`psiv_frame::stage_plane::HostArtSource`], and immediate post-hook
//! [`psiv_frame::presenter::PresentationState`] observation sync (#886).
//!
//! Uses only the committed MIT sandbox pack (`packs/sandbox/`) and synthetic
//! in-memory or temporary pack fixtures (no ROM bytes or private assets).

#[path = "support/png.rs"]
mod raw_png;

mod stage_plane {
    mod cutscene_and_overlays;
    mod title_and_battle;
    mod visibility_and_errors;
}

use std::cell::RefCell;
use std::path::Path;

use psiv_core::SceneOp;
use psiv_data::PackOverlay;
use psiv_frame::battle::art::Pictures;
use psiv_frame::battle::setup::BattleSetup;
use psiv_frame::presenter::PresentationState;
use psiv_frame::surface::Sheet;
use psiv_frame::{HEIGHT, Rect, WIDTH};
use psiv_pack::png;
use psiv_runtime::{
    BattleView, EnemyStatus, Frame as RuntimeFrame, FrameMode, PartyStatus, RuntimeEvent, Session,
};
use serde_json::{Value, json};

pub(crate) const SYNTH_PIC_SOURCE: u32 = 0x0012_3400;
pub(crate) const SYNTH_PIC_ART: u32 = 0x0012_0000;
pub(crate) const SYNTH_PIC_TILE: u16 = 256;
pub(crate) const SYNTH_TREE_ADDR: u32 = 0x0015_0000;

pub(crate) struct SandboxPictures {
    overlay: PackOverlay,
    diagnostics: RefCell<Vec<String>>,
}

impl SandboxPictures {
    pub(crate) fn new(overlay: PackOverlay) -> Self {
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

pub(crate) fn sandbox_copy(label: &str) -> (psiv_testkit::TempDir, PackOverlay) {
    let dir = psiv_testkit::scratch_dir(label);
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), dir.path());
    let overlay = PackOverlay::base(dir.path());
    (dir, overlay)
}

pub(crate) fn solid_indexed_png(width: u32, height: u32, index: u8, color: [u8; 3]) -> Vec<u8> {
    let mut palette = [[0, 0, 0]; 16];
    palette[usize::from(index)] = color;
    let pixels = vec![index; (width * height) as usize];
    png::encode_indexed(width, height, &pixels, &palette, &[0]).expect("indexed PNG encodes")
}

pub(crate) fn rect_indexed_png(
    width: u32,
    height: u32,
    fill: Rect,
    index: u8,
    color: [u8; 3],
    alpha: u8,
) -> Vec<u8> {
    let mut palette = [[0, 0, 0]; 16];
    palette[usize::from(index)] = color;
    let mut trns = [255u8; 16];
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
    let plte: Vec<u8> = palette.iter().flat_map(|c| *c).collect();
    raw_png::RawPng {
        width,
        height,
        depth: 8,
        colour: 3,
        plte: Some(&plte),
        trns: Some(&trns),
        pixels: &pixels,
    }
    .encode()
}

pub(crate) fn pixel(rgba: &[u8], x: usize, y: usize) -> [u8; 4] {
    rgba.as_chunks::<4>().0[y * WIDTH + x]
}

pub(crate) fn f32_rgba_to_u8(color: [f32; 4]) -> [u8; 4] {
    color.map(|c| (c * 255.0).round().clamp(0.0, 255.0) as u8)
}

pub(crate) fn blend_u8(dst: [u8; 3], src: [u8; 4]) -> [u8; 3] {
    let a = u16::from(src[3]);
    let inv = 255 - a;
    [0, 1, 2].map(|c| ((u16::from(src[c]) * a + u16::from(dst[c]) * inv + 127) / 255) as u8)
}

pub(crate) fn observe_synthetic_frame(
    state: &mut PresentationState,
    session: &Session,
    assets: &SandboxPictures,
    mut frame: RuntimeFrame,
) {
    frame.mode = FrameMode::Field;
    let token = state.begin_tick(Some(session.activity()));
    let effects = state.observe_synthetic_frame(token, session, frame, assets);
    assert!(state.is_synced_with(session), "{:?}", effects.errors);
}

pub(crate) fn send_scene_ops(
    state: &mut PresentationState,
    session: &Session,
    assets: &SandboxPictures,
    ops: Vec<SceneOp>,
) {
    let mut frame = RuntimeFrame::default();
    frame.events = ops
        .into_iter()
        .map(|op| RuntimeEvent::ScenePresentation {
            op,
            panel_dialogue_mode: false,
        })
        .collect();
    observe_synthetic_frame(state, session, assets, frame);
}

pub(crate) fn static_battle_view(setup: &BattleSetup) -> BattleView {
    let party = setup
        .party
        .iter()
        .map(|m| PartyStatus {
            fighter: m.fighter_id,
            name: m.name.as_str().into(),
            hp: m.hp,
            max_hp: m.hp,
            tp: m.tp,
            status: 0,
        })
        .collect();
    let enemies = setup
        .enemies
        .iter()
        .map(|e| EnemyStatus {
            fighter: e.fighter_id,
            name: e.name.as_str().into(),
            visible: true,
            enemy_id: e.enemy_id,
            position: None,
        })
        .collect();
    BattleView::command_idle(party, enemies)
}

/// Builds an editable sandbox pack carrying synthetic opening art, two
/// overlapping panels, a plane-A picture, a shopkeeper portrait, a ROM-addressed
/// dialogue tree for `RunText2`, and an optional live CRAM shadow on town.
pub(crate) fn build_cutscene_pack(
    label: &str,
    live_cram: bool,
) -> (psiv_testkit::TempDir, PackOverlay) {
    let (dir, overlay) = sandbox_copy(label);
    install_cutscene_assets(dir.path(), live_cram);
    (dir, overlay)
}

fn install_cutscene_assets(pack: &Path, live_cram: bool) {
    let pres = pack.join("presentation");
    std::fs::create_dir_all(&pres).expect("presentation dir");

    std::fs::write(
        pres.join("opening_background.png"),
        solid_indexed_png(16, 16, 1, [30, 60, 90]),
    )
    .expect("opening png");
    std::fs::write(
        pres.join("panel_a.png"),
        rect_indexed_png(
            WIDTH as u32,
            HEIGHT as u32,
            Rect::new(20, 48, 80, 60),
            2,
            [200, 40, 40],
            255,
        ),
    )
    .expect("panel_a png");
    std::fs::write(
        pres.join("panel_b.png"),
        rect_indexed_png(
            WIDTH as u32,
            HEIGHT as u32,
            Rect::new(40, 56, 60, 40),
            3,
            [40, 200, 60],
            255,
        ),
    )
    .expect("panel_b png");
    std::fs::write(
        pres.join("pic.png"),
        solid_indexed_png(64, 64, 1, [180, 180, 40]),
    )
    .expect("pic png");
    std::fs::write(
        pres.join("portrait_2.png"),
        solid_indexed_png(16, 16, 1, [220, 30, 200]),
    )
    .expect("portrait png");

    let hex = |words: &[u16; 16]| -> String { words.iter().map(|w| format!("{w:04X}")).collect() };
    let mut pal_a = [0x0000u16; 16];
    pal_a[0] = 0x0420;
    pal_a[1] = 0x000E;
    let mut pal_b = [0x0000u16; 16];
    pal_b[2] = 0x00E0;

    let manifest = json!({
        "opening_background": { "screen_y": 40 },
        "palettes": [
            { "rom_addr": "0x00100000", "words": 16, "raw_hex": hex(&pal_a) },
            { "rom_addr": "0x00100020", "words": 16, "raw_hex": hex(&pal_b) }
        ],
        "panels": [
            {
                "id": 1,
                "png": "presentation/panel_a.png",
                "art_tile_a": 0x0000,
                "art_tile_b": 0xFFFF,
                "palette_a": "0x00100000"
            },
            {
                "id": 2,
                "png": "presentation/panel_b.png",
                "art_tile_a": 0x2000,
                "art_tile_b": 0xFFFF,
                "palette_a": "0x00100020"
            }
        ],
        "scene_pictures": [
            {
                "source_rom_addr": format!("{SYNTH_PIC_SOURCE:#010x}"),
                "art": format!("{SYNTH_PIC_ART:#010x}"),
                "art_tile": SYNTH_PIC_TILE,
                "screen_x": 8,
                "screen_y": 16,
                "png": "presentation/pic.png"
            }
        ],
        "portraits": [
            { "id": "shopkeeper_2", "png": "presentation/portrait_2.png" }
        ],
        "temporary_objects": []
    });
    std::fs::write(
        pres.join("panels.json"),
        serde_json::to_vec_pretty(&manifest).expect("manifest json"),
    )
    .expect("panels.json");

    if live_cram {
        let mut words = vec![0x0000u16; 64];
        words[0] = 0x0246;
        words[1] = 0x000E;
        words[18] = 0x00E0;
        words[33] = 0x0E00;
        words[47] = 0x0EEE;
        let map_path = pack.join("maps/010_SandboxTown.json");
        let mut map: Value =
            serde_json::from_slice(&std::fs::read(&map_path).expect("town json")).expect("parse");
        map["map_update_palette"] = json!(words);
        std::fs::write(&map_path, serde_json::to_vec_pretty(&map).expect("encode"))
            .expect("write town");
    }

    let trees_path = pack.join("dialogue/trees.json");
    let mut trees: Value =
        serde_json::from_slice(&std::fs::read(&trees_path).expect("trees json")).expect("parse");
    if let Some(first) = trees["trees"].as_array_mut().and_then(|a| a.first_mut()) {
        first["rom_offset"] = json!(format!("{SYNTH_TREE_ADDR:#010x}"));
    }
    std::fs::write(
        &trees_path,
        serde_json::to_vec_pretty(&trees).expect("encode"),
    )
    .expect("write trees");
}
