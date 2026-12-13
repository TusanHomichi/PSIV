//! Credits pixels through the same public compositor the client uses.
use psiv_core::palette::PALETTE_WORDS;
use psiv_data::color::cram_rgb;
use psiv_data::{
    CreditsArt, CreditsCommands, CreditsFontUpload, CreditsMapping, CreditsPalette, CreditsText,
    Glyph, GlyphMetrics,
};
use psiv_data::{EndingCreditsAssets, FontFile};
use psiv_frame::WIDTH;
use psiv_frame::credits::{CreditsCompositor, PIXEL_BYTES};
use psiv_runtime::EndingCreditsView;

fn test_assets() -> (EndingCreditsAssets, FontFile, Vec<u8>) {
    // Tile $100 (Plane B small planet): solid index 2.
    // Tile $200 (Plane A large planet): left half index 3, right half transparent (0).
    // Tile $7C0 (CreditFont): solid index 2.
    let mut small = vec![0u8; 87 * 32];
    small[..32].fill(0x22);
    let mut large = vec![0u8; 67 * 32];
    for row in 0..8 {
        large[row * 4] = 0x33;
        large[row * 4 + 1] = 0x33;
        large[row * 4 + 2] = 0x00;
        large[row * 4 + 3] = 0x00;
    }
    let mut cfont = vec![0u8; 29 * 32];
    cfont[..32].fill(0x22);
    let assets = EndingCreditsAssets {
        version: psiv_data::CREDITS_VERSION,
        source_rom_sha256: "0".repeat(64),
        art: vec![
            CreditsArt {
                rom_addr: 0x1DE278,
                compression: "kosinski".into(),
                consumed: 1,
                vram_destination: 0x2000,
                tiles: small,
            },
            CreditsArt {
                rom_addr: 0x1DEA48,
                compression: "kosinski".into(),
                consumed: 1,
                vram_destination: 0x4000,
                tiles: large,
            },
            CreditsArt {
                rom_addr: 0x2A3350,
                compression: "nemesis".into(),
                consumed: 1,
                vram_destination: 0xF800,
                tiles: cfont,
            },
        ],
        font_upload: CreditsFontUpload {
            rom_addr: 0x7A26C,
            destination_tile: 0x7C0,
            art_rom_addr: 0x2A3350,
            terminator: 0xFFFF,
        },
        mappings: vec![
            CreditsMapping {
                rom_addr: 0x1DF09C,
                consumed: 1,
                base_tile: 0x100,
                ram_destinations: vec![0xFFFF_1000],
                columns: 16,
                rows: 28,
                words: vec![0x0100; 448],
            },
            CreditsMapping {
                rom_addr: 0x1DF17C,
                consumed: 1,
                base_tile: 0x100,
                ram_destinations: vec![0xFFFF_1380],
                columns: 16,
                rows: 28,
                words: vec![0x0100; 448],
            },
            CreditsMapping {
                rom_addr: 0x1DF294,
                consumed: 1,
                base_tile: 0x100,
                ram_destinations: vec![0xFFFF_1700],
                columns: 16,
                rows: 28,
                words: vec![0x0100; 448],
            },
            CreditsMapping {
                rom_addr: 0x1DF3E0,
                consumed: 1,
                base_tile: 0x100,
                ram_destinations: vec![0xFFFF_1A80, 0xFFFF_1E00],
                columns: 16,
                rows: 28,
                words: vec![0x0100; 448],
            },
            CreditsMapping {
                rom_addr: 0x1DF4C2,
                consumed: 1,
                base_tile: 0x2200,
                ram_destinations: vec![0xFFFF_2000],
                columns: 16,
                rows: 28,
                words: vec![0x2200; 448],
            },
        ],
        palettes: vec![
            CreditsPalette {
                rom_addr: 0x1DF53A,
                start_word: 0,
                words: vec![0; 32],
            },
            CreditsPalette {
                rom_addr: 0x1DF57A,
                start_word: 48,
                words: vec![0; 16],
            },
        ],
        commands: vec![
            CreditsCommands {
                rom_addr: 0x7A522,
                bytes: vec![0xFF, 0x00],
            },
            CreditsCommands {
                rom_addr: 0x7A548,
                bytes: vec![0xFF, 0x00],
            },
        ],
        headers: vec![CreditsText {
            rom_addr: 0x1FEE26,
            bytes: vec![0x80, 0xFF],
        }],
        names: vec![CreditsText {
            rom_addr: 0x1FEB42,
            bytes: vec![0x01, 0xFF],
        }],
        fade: CreditsPalette {
            rom_addr: 0x7A6DE,
            start_word: 50,
            words: vec![0; 40],
        },
    };
    let font = FontFile {
        format_version: 2,
        png: "dialogue/font.png".into(),
        by_char: Default::default(),
        glyphs: vec![Glyph {
            byte: 1,
            char: Some('A'),
            x: 0,
            y: 0,
            width: 8,
            height: 16,
            blank: false,
        }],
        glyph: GlyphMetrics {
            count: 1,
            width: 8,
            height: 16,
        },
        unmapped_glyphs: Vec::new(),
    };
    let font_rgba = vec![255u8; 8 * 16 * 4];
    (assets, font, font_rgba)
}

fn test_view() -> EndingCreditsView {
    EndingCreditsView {
        plane_a: Box::new([0; 2048]),
        plane_b: Box::new([0; 2048]),
        runtext2_vram: Box::new([None; 2048]),
        fg_y_scroll: 0,
        bg_y_scroll: 0,
        column_scroll: false,
        stage: 2,
        text_counter: 0x380,
        row_counter: 0,
        fade_control: 0,
        cred_text_a: 0,
        cred_text_b: 0,
        fade_step: 0,
        revision: 1,
    }
}

fn pixel(rgba: &[u8], x: usize, y: usize) -> [u8; 3] {
    let i = (y * WIDTH + x) * 4;
    [rgba[i], rgba[i + 1], rgba[i + 2]]
}

#[test]
fn compositor_respects_vdp_priority_column_scroll_and_live_cram() {
    let (assets, font, font_rgba) = test_assets();
    let comp = CreditsCompositor::new(&assets, &font, &font_rgba, 8, 16);
    let mut cram = [0u16; PALETTE_WORDS];
    cram[0] = 0x0222; // backdrop
    cram[2] = 0x0E00; // line 0 index 2 (Plane B sun)
    cram[16 + 3] = 0x00E0; // line 1 index 3 (Plane A planet)
    cram[48 + 2] = 0x000E; // line 3 index 2 (Header on Plane A right half)

    let mut view = test_view();
    view.fg_y_scroll = 16;
    view.column_scroll = true;
    // Plane B tile $0100 (line 0, low prio) at (0, 0).
    view.plane_b[0] = 0x0100;
    // Plane A tile $2200 (line 1, low prio) at row 2 col 0 (y = 16).
    view.plane_a[2 * 64] = 0x2200;
    // Plane A header tile $E7C0 (line 3, high prio) at row 0 col 17 (x = 136).
    view.plane_a[17] = 0xE7C0;

    let mut out = vec![0u8; PIXEL_BYTES];
    comp.compose(&view, &cram, &mut out);

    // At (0, 0): Plane A planet (index 3, green) occludes Plane B (blue).
    assert_eq!(pixel(&out, 0, 0), cram_rgb(0x00E0));
    // At (4, 0): Plane A planet pixel is transparent (0), revealing Plane B (blue).
    assert_eq!(pixel(&out, 4, 0), cram_rgb(0x0E00));
    // At (136, 0): column_scroll locks x >= 128 to vscroll 0, so header draws at sy=0 (red).
    assert_eq!(pixel(&out, 136, 0), cram_rgb(0x000E));
    // At (200, 0): empty cell shows backdrop word 0.
    assert_eq!(pixel(&out, 200, 0), cram_rgb(0x0222));

    // Negative control: turning column_scroll off scrolls the header away from sy=0.
    view.column_scroll = false;
    comp.compose(&view, &cram, &mut out);
    assert_eq!(pixel(&out, 136, 0), cram_rgb(0x0222));
}

#[test]
fn runtext2_halves_flip_independently_on_plane_a() {
    let (assets, font, mut font_rgba) = test_assets();
    // One ink pixel per half, at different positions within the 8×8 tiles.
    font_rgba.fill(0);
    font_rgba[(2 * 8 + 1) * 4 + 3] = 255;
    font_rgba[((8 + 4) * 8 + 3) * 4 + 3] = 255;
    let comp = CreditsCompositor::new(&assets, &font, &font_rgba, 8, 16);
    let mut cram = [0; PALETTE_WORDS];
    cram[47] = 0x000E; // RunText2 ink on line 2
    cram[2] = 0x0E00; // Plane B art on line 0
    cram[32 + 2] = 0x00E0; // same art on line 2

    let mut view = test_view();
    view.runtext2_vram[0x100] = Some((1, 0));
    view.runtext2_vram[0x101] = Some((1, 1));
    view.plane_a[0] = 0x4900; // top, horizontal flip
    view.plane_a[64] = 0x5101; // bottom, vertical flip
    // Plane B still reads the solid art at $100 under both halves.
    view.plane_b[0] = 0x0100;
    view.plane_b[64] = 0x0100;

    let mut out = vec![0; PIXEL_BYTES];
    comp.compose(&view, &cram, &mut out);
    assert_eq!(pixel(&out, 6, 2), cram_rgb(cram[47]));
    assert_eq!(pixel(&out, 3, 8 + 3), cram_rgb(cram[47]));
    assert_eq!(pixel(&out, 1, 2), cram_rgb(cram[2]));
    assert_eq!(pixel(&out, 3, 8 + 4), cram_rgb(cram[2]));

    // Negative control: clearing just the top slot restores its underlying art.
    view.runtext2_vram[0x100] = None;
    comp.compose(&view, &cram, &mut out);
    assert_eq!(pixel(&out, 6, 2), cram_rgb(cram[32 + 2]));
    assert_eq!(pixel(&out, 3, 8 + 3), cram_rgb(cram[47]));
}
