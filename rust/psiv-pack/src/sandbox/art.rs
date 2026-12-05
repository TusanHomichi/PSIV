//! Procedural MIT-licensed PNG artwork and bitmap font generation for [`super`].

use std::collections::BTreeMap;

use crate::PackError;
use crate::png::{PngError, encode_indexed_with_sha256};

/// Character order in `dialogue/font.png` and `dialogue/font.json`.
pub(super) const DIALOGUE_CHARS: &str =
    "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz !'.0123456789,-?:<>+/()_";

pub(super) struct GeneratedImages {
    pub(super) files: Vec<(String, Vec<u8>)>,
    pub(super) digests: BTreeMap<String, String>,
}

impl GeneratedImages {
    fn new() -> Self {
        Self {
            files: Vec::new(),
            digests: BTreeMap::new(),
        }
    }

    fn push_indexed(
        &mut self,
        rel_path: &str,
        width: u32,
        height: u32,
        pixels: &[u8],
        palette: &[[u8; 3]],
        transparent: &[u8],
    ) -> Result<(), PackError> {
        let (bytes, sha256) =
            encode_indexed_with_sha256(width, height, pixels, palette, transparent)
                .map_err(|e: PngError| PackError(format!("{rel_path}: {e}")))?;
        self.digests.insert(rel_path.to_owned(), sha256);
        self.files.push((rel_path.to_owned(), bytes));
        Ok(())
    }
}

pub(super) fn generate_all_art() -> Result<GeneratedImages, PackError> {
    let mut out = GeneratedImages::new();
    build_fonts_and_ui(&mut out)?;
    build_portraits(&mut out)?;
    build_maps(&mut out)?;
    build_sprites(&mut out)?;
    build_title(&mut out)?;
    build_battle_art(&mut out)?;
    Ok(out)
}

struct Canvas<'a> {
    buf: &'a mut [u8],
    width: u32,
    height: u32,
}

impl<'a> Canvas<'a> {
    fn new(buf: &'a mut [u8], width: u32, height: u32) -> Self {
        Self { buf, width, height }
    }

    fn set_px(&mut self, x: i32, y: i32, color: u8) {
        if x < 0 || y < 0 {
            return;
        }
        let (ux, uy) = (x as u32, y as u32);
        if ux < self.width && uy < self.height {
            self.buf[(uy * self.width + ux) as usize] = color;
        }
    }

    fn fill_rect(&mut self, rx: i32, ry: i32, rw: i32, rh: i32, c: u8) {
        for y in ry..(ry + rh) {
            for x in rx..(rx + rw) {
                self.set_px(x, y, c);
            }
        }
    }

    fn draw_char_8x8(&mut self, ox: i32, oy: i32, ch: char, fg: u8, shadow: Option<u8>) {
        let rows = glyph_8x8(ch);
        for (row_idx, &bits) in rows.iter().enumerate() {
            for col_idx in 0..8i32 {
                if (bits & (1 << (7 - col_idx))) != 0 {
                    if let Some(sh) = shadow {
                        self.set_px(ox + col_idx + 1, oy + row_idx as i32 + 1, sh);
                    }
                    self.set_px(ox + col_idx, oy + row_idx as i32, fg);
                }
            }
        }
    }

    fn draw_text(&mut self, ox: i32, oy: i32, text: &str, fg: u8, shadow: Option<u8>) {
        for (idx, ch) in text.chars().enumerate() {
            self.draw_char_8x8(ox + (idx as i32) * 8, oy, ch, fg, shadow);
        }
    }
}

fn build_fonts_and_ui(out: &mut GeneratedImages) -> Result<(), PackError> {
    // 1. dialogue/font.png (8x16 cells across DIALOGUE_CHARS)
    let font_pal = [[0, 0, 0], [244, 248, 255], [18, 28, 60]];
    let count = DIALOGUE_CHARS.chars().count() as u32;
    let fw = count * 8;
    let fh = 16u32;
    let mut font_px = vec![0u8; (fw * fh) as usize];
    {
        let mut canvas = Canvas::new(&mut font_px, fw, fh);
        for (idx, ch) in DIALOGUE_CHARS.chars().enumerate() {
            canvas.draw_char_8x8((idx as i32) * 8, 4, ch, 1, Some(2));
        }
    }
    out.push_indexed("dialogue/font.png", fw, fh, &font_px, &font_pal, &[0])?;

    // 2. dialogue/menu_font.png (128x48, exact 16x6 grid matching menu_font::retail_glyphs)
    let mw = 128u32;
    let mh = 48u32;
    let mut mpx = vec![0u8; (mw * mh) as usize];
    {
        let mut canvas = Canvas::new(&mut mpx, mw, mh);
        let mut put_menu = |grid_index: usize, ch: char| {
            let gx = ((grid_index % 16) * 8) as i32;
            let gy = ((grid_index / 16) * 8) as i32;
            canvas.draw_char_8x8(gx, gy, ch, 1, None);
        };
        for (i, ch) in ('A'..='Z').enumerate() {
            put_menu(i, ch);
        }
        for (i, ch) in ('0'..='9').enumerate() {
            put_menu(i + 26, ch);
        }
        for (i, ch) in ('a'..='z').enumerate() {
            put_menu(i + 56, ch);
        }
        for (idx, ch) in [
            (48usize, '-'),
            (49, '!'),
            (50, '?'),
            (51, ':'),
            (54, '<'),
            (55, '>'),
            (82, '.'),
            (83, '\''),
            (84, ','),
        ] {
            put_menu(idx, ch);
        }
    }
    out.push_indexed("dialogue/menu_font.png", mw, mh, &mpx, &font_pal, &[0])?;

    // 3. dialogue/window.png (1024x8 = 128 tiles covering $680..=$6FF)
    // Palette matches cobalt RPG frame (0=transp, 1=border light, 2=bevel blue, 3=deep cobalt fill)
    let win_pal = [[0, 0, 0], [232, 240, 255], [72, 122, 224], [20, 48, 128]];
    let ww = 128u32 * 8;
    let wh = 8u32;
    let mut wpx = vec![3u8; (ww * wh) as usize];
    {
        let mut canvas = Canvas::new(&mut wpx, ww, wh);
        for tile in 0..128i32 {
            let tx = tile * 8;
            match tile {
                0 => {
                    // fill ($680)
                    canvas.fill_rect(tx, 0, 8, 8, 3);
                }
                1 | 115 => {
                    // left_edge / battle side ($6F3)
                    canvas.fill_rect(tx, 0, 2, 8, 1);
                    canvas.fill_rect(tx + 2, 0, 1, 8, 2);
                }
                2 => {
                    // right_edge
                    canvas.fill_rect(tx + 6, 0, 2, 8, 1);
                    canvas.fill_rect(tx + 5, 0, 1, 8, 2);
                }
                3 | 106 => {
                    // top_edge / battle top edge ($6EA)
                    canvas.fill_rect(tx, 0, 8, 2, 1);
                    canvas.fill_rect(tx, 2, 8, 1, 2);
                }
                4 => {
                    // bottom_edge
                    canvas.fill_rect(tx, 6, 8, 2, 1);
                    canvas.fill_rect(tx, 5, 8, 1, 2);
                }
                5 | 105 => {
                    // top_left / battle corner ($6E9)
                    canvas.fill_rect(tx, 0, 8, 2, 1);
                    canvas.fill_rect(tx, 0, 2, 8, 1);
                    canvas.fill_rect(tx + 2, 2, 6, 1, 2);
                    canvas.fill_rect(tx + 2, 2, 1, 6, 2);
                }
                6 => {
                    // top_right
                    canvas.fill_rect(tx, 0, 8, 2, 1);
                    canvas.fill_rect(tx + 6, 0, 2, 8, 1);
                    canvas.fill_rect(tx, 2, 6, 1, 2);
                    canvas.fill_rect(tx + 5, 2, 1, 6, 2);
                }
                7 => {
                    // bottom_left
                    canvas.fill_rect(tx, 6, 8, 2, 1);
                    canvas.fill_rect(tx, 0, 2, 8, 1);
                    canvas.fill_rect(tx + 2, 5, 6, 1, 2);
                    canvas.fill_rect(tx + 2, 0, 1, 6, 2);
                }
                8 => {
                    // bottom_right
                    canvas.fill_rect(tx, 6, 8, 2, 1);
                    canvas.fill_rect(tx + 6, 0, 2, 8, 1);
                    canvas.fill_rect(tx, 5, 6, 1, 2);
                    canvas.fill_rect(tx + 5, 0, 1, 6, 2);
                }
                9..=11 => {
                    // top caps
                    canvas.fill_rect(tx, 0, 8, 2, 1);
                    canvas.fill_rect(tx, 2, 8, 1, 2);
                }
                102 => {
                    // battle list arrow ($6E6)
                    canvas.fill_rect(tx + 2, 1, 1, 6, 1);
                    canvas.fill_rect(tx + 3, 2, 1, 4, 1);
                    canvas.fill_rect(tx + 4, 3, 2, 2, 1);
                }
                103 => {
                    // battle dim/blue cursor ($6E7)
                    canvas.fill_rect(tx + 1, 2, 5, 4, 2);
                }
                104 => {
                    // battle red/selected cursor ($6E8)
                    canvas.fill_rect(tx + 1, 2, 5, 4, 1);
                }
                12..=15 | 116 | 117 => {
                    // portrait seams / dividers ($6F4, $6F5)
                    canvas.fill_rect(tx + 3, 0, 2, 8, 1);
                }
                _ => {}
            }
        }
    }
    out.push_indexed("dialogue/window.png", ww, wh, &wpx, &win_pal, &[0])?;

    // 4. dialogue/arrow.png (16x8 two-frame scroll indicator)
    let mut apx = vec![0u8; 16 * 8];
    {
        let mut canvas = Canvas::new(&mut apx, 16, 8);
        for frame in 0..2i32 {
            let oy = frame;
            let ox = frame * 8 + 1;
            canvas.fill_rect(ox, oy + 2, 6, 1, 1);
            canvas.fill_rect(ox + 1, oy + 3, 4, 1, 1);
            canvas.fill_rect(ox + 2, oy + 4, 2, 1, 1);
        }
    }
    out.push_indexed("dialogue/arrow.png", 16, 8, &apx, &font_pal, &[0])?;
    Ok(())
}

fn build_portraits(out: &mut GeneratedImages) -> Result<(), PackError> {
    let pal = [
        [16, 24, 56],
        [44, 92, 184],
        [240, 200, 168],
        [48, 160, 224],
        [244, 248, 255],
    ];
    for (path, accent) in [
        ("dialogue/portraits/01_Guide.png", 3u8),
        ("dialogue/portraits/02_Scout.png", 1u8),
    ] {
        let mut px = vec![0u8; 48 * 48];
        let mut canvas = Canvas::new(&mut px, 48, 48);
        canvas.fill_rect(2, 2, 44, 44, 1);
        canvas.fill_rect(4, 4, 40, 40, 0);
        // Shoulders & tunic
        canvas.fill_rect(12, 30, 24, 14, accent);
        // Head & visor/hair accent
        canvas.fill_rect(16, 12, 16, 18, 2);
        canvas.fill_rect(15, 9, 18, 6, accent);
        canvas.fill_rect(19, 19, 3, 3, 4);
        canvas.fill_rect(26, 19, 3, 3, 4);
        out.push_indexed(path, 48, 48, &px, &pal, &[])?;
    }
    Ok(())
}

fn build_maps(out: &mut GeneratedImages) -> Result<(), PackError> {
    // Town 320x224 (20x14 cells of 16x16), Hall 192x160 (12x10 cells of 16x16)
    let pal = [
        [20, 32, 28],    // 0 deep border/shadow
        [42, 92, 56],    // 1 emerald grass dark
        [60, 124, 72],   // 2 emerald grass light
        [108, 114, 134], // 3 stone cobble
        [136, 144, 166], // 4 cobble highlight
        [52, 62, 88],    // 5 wall stone
        [80, 96, 132],   // 6 wall top
        [216, 168, 68],  // 7 golden archway/accent
    ];
    // 010_SandboxTown: 320x224
    let (tw, th) = (320u32, 224u32);
    let mut tpx = vec![1u8; (tw * th) as usize];
    for y in 0..th {
        for x in 0..tw {
            let cx = x / 16;
            let cy = y / 16;
            let c = if cy == 0 || cy == 13 || cx == 0 || cx == 19 {
                if (y % 16) < 4 { 6 } else { 5 }
            } else if cx == 10 && cy == 2 {
                7 // glowing golden doorway warp to Hall
            } else if (6..=13).contains(&cx) && (3..=10).contains(&cy) {
                if (x + y) % 16 < 2 { 4 } else { 3 }
            } else if ((x / 8) + (y / 8)) % 2 == 0 {
                2
            } else {
                1
            };
            tpx[(y * tw + x) as usize] = c;
        }
    }
    out.push_indexed("maps/010_SandboxTown.png", tw, th, &tpx, &pal, &[])?;

    // 011_SandboxHall: 192x160
    let (hw, hh) = (192u32, 160u32);
    let mut hpx = vec![3u8; (hw * hh) as usize];
    for y in 0..hh {
        for x in 0..hw {
            let cx = x / 16;
            let cy = y / 16;
            let c = if cy == 0 || cy == 9 || cx == 0 || cx == 11 {
                if cx == 5 && cy == 8 {
                    7
                } else if (y % 16) < 4 {
                    6
                } else {
                    5
                }
            } else if cx == 5 && cy == 8 {
                7 // return doorway warp
            } else if ((x / 8) + (y / 8)) % 2 == 0 {
                4
            } else {
                3
            };
            hpx[(y * hw + x) as usize] = c;
        }
    }
    out.push_indexed("maps/011_SandboxHall.png", hw, hh, &hpx, &pal, &[])?;
    Ok(())
}

fn build_sprites(out: &mut GeneratedImages) -> Result<(), PackError> {
    // 8 frames left-to-right of 16x24 => 128x24
    let build_sheet = |body_color: u8, hair_color: u8| -> (Vec<u8>, [[u8; 3]; 6]) {
        let pal = [
            [0, 0, 0],
            [24, 24, 36],
            [240, 200, 168],
            [40, 112, 224],
            [212, 128, 48],
            [236, 242, 255],
        ];
        let (w, h) = (128u32, 24u32);
        let mut px = vec![0u8; (w * h) as usize];
        let mut canvas = Canvas::new(&mut px, w, h);
        for frame in 0..8i32 {
            let fx = frame * 16;
            let stride = if frame % 2 == 1 { 1 } else { 0 };
            // Hair / hat
            canvas.fill_rect(fx + 4, 2, 8, 5, hair_color);
            // Face
            canvas.fill_rect(fx + 4, 7, 8, 6, 2);
            if frame / 2 != 1 {
                canvas.set_px(fx + 6, 9, 1);
                canvas.set_px(fx + 9, 9, 1);
            }
            // Tunic
            canvas.fill_rect(fx + 3, 13, 10, 6, body_color);
            // Boots (alternating step offset)
            canvas.fill_rect(fx + 4, 19 + stride, 3, 4 - stride, 1);
            canvas.fill_rect(fx + 9, 19 + (1 - stride), 3, 3 + stride, 1);
        }
        (px, pal)
    };
    let (hero_px, hero_pal) = build_sheet(3, 4);
    out.push_indexed("sprites/hero.png", 128, 24, &hero_px, &hero_pal, &[0])?;
    let (guide_px, guide_pal) = build_sheet(5, 3);
    out.push_indexed("sprites/guide.png", 128, 24, &guide_px, &guide_pal, &[0])?;
    Ok(())
}

fn build_title(out: &mut GeneratedImages) -> Result<(), PackError> {
    // Title backdrop 320x224
    let bg_pal = [[8, 12, 28], [16, 28, 68], [28, 56, 124], [192, 224, 255]];
    let mut bg = vec![0u8; 320 * 224];
    for y in 0..224u32 {
        let band = if y < 64 {
            0
        } else if y < 140 {
            1
        } else {
            2
        };
        for x in 0..320u32 {
            let star = (x * 73 + y * 137) % 197 == 0;
            bg[(y * 320 + x) as usize] = if star { 3 } else { band };
        }
    }
    out.push_indexed("title/background.png", 320, 224, &bg, &bg_pal, &[])?;
    out.push_indexed(
        "presentation/opening_background.png",
        320,
        160,
        &bg[..320 * 160],
        &bg_pal,
        &[],
    )?;

    let mut top = vec![1u8; 320 * 32];
    Canvas::new(&mut top, 320, 32).fill_rect(0, 28, 320, 4, 2);
    out.push_indexed("title/titlebarbgtoppart.png", 320, 32, &top, &bg_pal, &[])?;

    // Standard UI text palette (index 1 white, 2 deep outline, 3 exact BASE_PROMPT=(238,238,65))
    let ui_pal = [[0, 0, 0], [240, 246, 255], [20, 36, 92], [238, 238, 65]];
    let make_banner = |w: u32, h: u32, text: &str, fg: u8| -> Vec<u8> {
        let mut px = vec![0u8; (w * h) as usize];
        let ox = ((w as i32) - (text.chars().count() as i32) * 8) / 2;
        let oy = ((h as i32) - 8) / 2;
        Canvas::new(&mut px, w, h).draw_text(ox, oy, text, fg, Some(2));
        px
    };

    out.push_indexed(
        "title/sega_logo.png",
        160,
        24,
        &make_banner(160, 24, "RUST ENGINE RUNTIME", 1),
        &ui_pal,
        &[0],
    )?;
    out.push_indexed(
        "title/title_logo.png",
        160,
        40,
        &make_banner(160, 40, "PSIV SANDBOX", 1),
        &ui_pal,
        &[0],
    )?;
    out.push_indexed(
        "title/subtitle.png",
        176,
        16,
        &make_banner(176, 16, "ZERO-ROM EDITION", 1),
        &ui_pal,
        &[0],
    )?;
    // CRITICAL: Press Start must use index 3 == (238, 238, 65) so press_start_cycle animates it!
    out.push_indexed(
        "title/press_start.png",
        160,
        16,
        &make_banner(160, 16, "PRESS ENTER OR Z", 3),
        &ui_pal,
        &[0],
    )?;
    out.push_indexed(
        "title/copyright.png",
        176,
        16,
        &make_banner(176, 16, "MIT ORIGINAL ASSETS", 1),
        &ui_pal,
        &[0],
    )?;
    Ok(())
}

fn build_battle_art(out: &mut GeneratedImages) -> Result<(), PackError> {
    // 1. Background (320x160)
    let bg_pal = [[12, 20, 48], [24, 48, 96], [48, 96, 64], [140, 200, 140]];
    let mut bpx = vec![0u8; 320 * 160];
    {
        let mut canvas = Canvas::new(&mut bpx, 320, 160);
        canvas.fill_rect(0, 96, 320, 64, 2);
        canvas.fill_rect(0, 94, 320, 2, 3);
    }
    out.push_indexed(
        "battle/art/backgrounds/00_Meadow.png",
        320,
        160,
        &bpx,
        &bg_pal,
        &[],
    )?;

    // 2. Fusion frames 0..8 (48x32)
    let fus_pal = [[0, 0, 0], [180, 236, 255]];
    let fpx = vec![0u8; 48 * 32];
    for idx in 0..psiv_data::FUSION_FRAMES {
        let rel = format!("battle/art/fusion/{idx}.png");
        out.push_indexed(&rel, 48, 32, &fpx, &fus_pal, &[0])?;
    }

    // 3. Enemy indexed CRAM art (32x32, palette indices 0..16 using CRAM indices 1..=3)
    let mut e_pal = [[0u8; 3]; 16];
    e_pal[1] = [64, 180, 240];
    e_pal[2] = [32, 96, 180];
    e_pal[3] = [240, 248, 255];
    let mut epx = vec![0u8; 32 * 32];
    {
        let mut canvas = Canvas::new(&mut epx, 32, 32);
        canvas.fill_rect(6, 10, 20, 18, 1);
        canvas.fill_rect(8, 22, 16, 6, 2);
        canvas.fill_rect(11, 15, 3, 3, 3);
        canvas.fill_rect(18, 15, 3, 3, 3);
    }
    out.push_indexed("battle/art/enemies/slime.png", 32, 32, &epx, &e_pal, &[0])?;

    // 4. Character back pose (32x48) + status portrait (80x80)
    let c_pal = [[0, 0, 0], [40, 112, 224], [240, 200, 168], [212, 128, 48]];
    let mut cpx = vec![0u8; 32 * 48];
    {
        let mut canvas = Canvas::new(&mut cpx, 32, 48);
        canvas.fill_rect(10, 8, 12, 10, 3);
        canvas.fill_rect(8, 18, 16, 18, 1);
    }
    out.push_indexed(
        "battle/art/characters/hero_0.png",
        32,
        48,
        &cpx,
        &c_pal,
        &[0],
    )?;

    let sp_pal = [[16, 28, 72], [44, 92, 184], [240, 200, 168], [212, 128, 48]];
    let mut spx = vec![0u8; 80 * 80];
    {
        let mut canvas = Canvas::new(&mut spx, 80, 80);
        canvas.fill_rect(4, 4, 72, 72, 1);
        canvas.fill_rect(8, 8, 64, 64, 0);
        canvas.fill_rect(28, 20, 24, 24, 2);
        canvas.fill_rect(24, 14, 32, 10, 3);
    }
    out.push_indexed(
        "battle/art/characters/hero_status.png",
        80,
        80,
        &spx,
        &sp_pal,
        &[],
    )?;
    Ok(())
}

fn glyph_8x8(ch: char) -> [u8; 8] {
    match ch {
        'A' => [0x3C, 0x66, 0x66, 0x7E, 0x66, 0x66, 0x66, 0x00],
        'B' => [0x7C, 0x66, 0x66, 0x7C, 0x66, 0x66, 0x7C, 0x00],
        'C' => [0x3C, 0x66, 0x60, 0x60, 0x60, 0x66, 0x3C, 0x00],
        'D' => [0x78, 0x6C, 0x66, 0x66, 0x66, 0x6C, 0x78, 0x00],
        'E' => [0x7E, 0x60, 0x60, 0x78, 0x60, 0x60, 0x7E, 0x00],
        'F' => [0x7E, 0x60, 0x60, 0x78, 0x60, 0x60, 0x60, 0x00],
        'G' => [0x3C, 0x66, 0x60, 0x6E, 0x66, 0x66, 0x3E, 0x00],
        'H' => [0x66, 0x66, 0x66, 0x7E, 0x66, 0x66, 0x66, 0x00],
        'I' => [0x3C, 0x18, 0x18, 0x18, 0x18, 0x18, 0x3C, 0x00],
        'J' => [0x1E, 0x0C, 0x0C, 0x0C, 0x6C, 0x6C, 0x38, 0x00],
        'K' => [0x66, 0x6C, 0x78, 0x70, 0x78, 0x6C, 0x66, 0x00],
        'L' => [0x60, 0x60, 0x60, 0x60, 0x60, 0x60, 0x7E, 0x00],
        'M' => [0x63, 0x77, 0x7F, 0x6B, 0x63, 0x63, 0x63, 0x00],
        'N' => [0x66, 0x76, 0x7E, 0x7E, 0x6E, 0x66, 0x66, 0x00],
        'O' => [0x3C, 0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x00],
        'P' => [0x7C, 0x66, 0x66, 0x7C, 0x60, 0x60, 0x60, 0x00],
        'Q' => [0x3C, 0x66, 0x66, 0x66, 0x6A, 0x6C, 0x36, 0x00],
        'R' => [0x7C, 0x66, 0x66, 0x7C, 0x6C, 0x66, 0x66, 0x00],
        'S' => [0x3C, 0x66, 0x60, 0x3C, 0x06, 0x66, 0x3C, 0x00],
        'T' => [0x7E, 0x18, 0x18, 0x18, 0x18, 0x18, 0x18, 0x00],
        'U' => [0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x00],
        'V' => [0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x18, 0x00],
        'W' => [0x63, 0x63, 0x63, 0x6B, 0x7F, 0x77, 0x63, 0x00],
        'X' => [0x66, 0x66, 0x3C, 0x18, 0x3C, 0x66, 0x66, 0x00],
        'Y' => [0x66, 0x66, 0x66, 0x3C, 0x18, 0x18, 0x18, 0x00],
        'Z' => [0x7E, 0x06, 0x0C, 0x18, 0x30, 0x60, 0x7E, 0x00],
        'a' => [0x00, 0x00, 0x3C, 0x06, 0x3E, 0x66, 0x3E, 0x00],
        'b' => [0x60, 0x60, 0x7C, 0x66, 0x66, 0x66, 0x7C, 0x00],
        'c' => [0x00, 0x00, 0x3C, 0x60, 0x60, 0x60, 0x3C, 0x00],
        'd' => [0x06, 0x06, 0x3E, 0x66, 0x66, 0x66, 0x3E, 0x00],
        'e' => [0x00, 0x00, 0x3C, 0x66, 0x7E, 0x60, 0x3C, 0x00],
        'f' => [0x1C, 0x30, 0x7C, 0x30, 0x30, 0x30, 0x30, 0x00],
        'g' => [0x00, 0x3E, 0x66, 0x66, 0x3E, 0x06, 0x3C, 0x00],
        'h' => [0x60, 0x60, 0x7C, 0x66, 0x66, 0x66, 0x66, 0x00],
        'i' => [0x18, 0x00, 0x38, 0x18, 0x18, 0x18, 0x3C, 0x00],
        'j' => [0x0C, 0x00, 0x1C, 0x0C, 0x0C, 0x6C, 0x38, 0x00],
        'k' => [0x60, 0x60, 0x66, 0x6C, 0x78, 0x6C, 0x66, 0x00],
        'l' => [0x38, 0x18, 0x18, 0x18, 0x18, 0x18, 0x3C, 0x00],
        'm' => [0x00, 0x00, 0x66, 0x7F, 0x6B, 0x63, 0x63, 0x00],
        'n' => [0x00, 0x00, 0x7C, 0x66, 0x66, 0x66, 0x66, 0x00],
        'o' => [0x00, 0x00, 0x3C, 0x66, 0x66, 0x66, 0x3C, 0x00],
        'p' => [0x00, 0x00, 0x7C, 0x66, 0x7C, 0x60, 0x60, 0x00],
        'q' => [0x00, 0x00, 0x3E, 0x66, 0x3E, 0x06, 0x06, 0x00],
        'r' => [0x00, 0x00, 0x7C, 0x66, 0x60, 0x60, 0x60, 0x00],
        's' => [0x00, 0x00, 0x3E, 0x60, 0x3C, 0x06, 0x7C, 0x00],
        't' => [0x30, 0x30, 0x7C, 0x30, 0x30, 0x30, 0x1C, 0x00],
        'u' => [0x00, 0x00, 0x66, 0x66, 0x66, 0x66, 0x3E, 0x00],
        'v' => [0x00, 0x00, 0x66, 0x66, 0x66, 0x3C, 0x18, 0x00],
        'w' => [0x00, 0x00, 0x63, 0x63, 0x6B, 0x7F, 0x36, 0x00],
        'x' => [0x00, 0x00, 0x66, 0x3C, 0x18, 0x3C, 0x66, 0x00],
        'y' => [0x00, 0x00, 0x66, 0x66, 0x3E, 0x06, 0x3C, 0x00],
        'z' => [0x00, 0x00, 0x7E, 0x0C, 0x18, 0x30, 0x7E, 0x00],
        '0' => [0x3C, 0x66, 0x6E, 0x76, 0x66, 0x66, 0x3C, 0x00],
        '1' => [0x18, 0x38, 0x18, 0x18, 0x18, 0x18, 0x7E, 0x00],
        '2' => [0x3C, 0x66, 0x06, 0x1C, 0x30, 0x60, 0x7E, 0x00],
        '3' => [0x3C, 0x66, 0x06, 0x1C, 0x06, 0x66, 0x3C, 0x00],
        '4' => [0x0C, 0x1C, 0x3C, 0x6C, 0x7E, 0x0C, 0x0C, 0x00],
        '5' => [0x7E, 0x60, 0x7C, 0x06, 0x06, 0x66, 0x3C, 0x00],
        '6' => [0x3C, 0x60, 0x7C, 0x66, 0x66, 0x66, 0x3C, 0x00],
        '7' => [0x7E, 0x66, 0x0C, 0x18, 0x18, 0x18, 0x18, 0x00],
        '8' => [0x3C, 0x66, 0x66, 0x3C, 0x66, 0x66, 0x3C, 0x00],
        '9' => [0x3C, 0x66, 0x66, 0x3E, 0x06, 0x66, 0x3C, 0x00],
        '!' => [0x18, 0x18, 0x18, 0x18, 0x18, 0x00, 0x18, 0x00],
        '?' => [0x3C, 0x66, 0x06, 0x1C, 0x18, 0x00, 0x18, 0x00],
        ':' => [0x00, 0x18, 0x18, 0x00, 0x18, 0x18, 0x00, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x7E, 0x00, 0x00, 0x00, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0x18, 0x00],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0x18, 0x30],
        '\'' => [0x18, 0x18, 0x30, 0x00, 0x00, 0x00, 0x00, 0x00],
        '<' => [0x06, 0x0C, 0x18, 0x30, 0x18, 0x0C, 0x06, 0x00],
        '>' => [0x60, 0x30, 0x18, 0x0C, 0x18, 0x30, 0x60, 0x00],
        '/' => [0x06, 0x0C, 0x18, 0x30, 0x60, 0x40, 0x00, 0x00],
        '+' => [0x00, 0x18, 0x18, 0x7E, 0x18, 0x18, 0x00, 0x00],
        '(' => [0x0C, 0x18, 0x30, 0x30, 0x30, 0x18, 0x0C, 0x00],
        ')' => [0x30, 0x18, 0x0C, 0x0C, 0x0C, 0x18, 0x30, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7E, 0x00],
        _ => [0x00; 8],
    }
}
