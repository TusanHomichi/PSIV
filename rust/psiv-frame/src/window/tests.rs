//! The window chrome's pure half: the role atlas, its flips and the cell order.

use std::collections::BTreeSet;

use psiv_data::Role;

use super::{ROLES, TileSpec, nine_slice, pack_window_atlas};

#[test]
fn packed_atlas_places_every_role_at_expected_region_with_flips() {
    // 32x8 strip with 4 distinct 8x8 source tiles; every pixel uniquely
    // encodes (tile_index, local_x, local_y, 255).
    let (strip_w, strip_h) = (32u32, 8u32);
    let mut strip = vec![0u8; (strip_w * strip_h * 4) as usize];
    for y in 0..strip_h {
        for x in 0..strip_w {
            let idx = ((y * strip_w + x) * 4) as usize;
            strip[idx] = (x / 8) as u8;
            strip[idx + 1] = (x % 8) as u8;
            strip[idx + 2] = y as u8;
            strip[idx + 3] = 255;
        }
    }
    let specs = [
        // CornerTopLeft: tile 1, unflipped
        TileSpec {
            x: 8,
            y: 0,
            width: 8,
            height: 8,
            flip_h: false,
            flip_v: false,
        },
        // CornerTopRight: tile 1, H-flipped
        TileSpec {
            x: 8,
            y: 0,
            width: 8,
            height: 8,
            flip_h: true,
            flip_v: false,
        },
        // CornerBottomLeft: tile 1, V-flipped
        TileSpec {
            x: 8,
            y: 0,
            width: 8,
            height: 8,
            flip_h: false,
            flip_v: true,
        },
        // CornerBottomRight: tile 1, H+V-flipped
        TileSpec {
            x: 8,
            y: 0,
            width: 8,
            height: 8,
            flip_h: true,
            flip_v: true,
        },
        // EdgeTop: tile 2, unflipped
        TileSpec {
            x: 16,
            y: 0,
            width: 8,
            height: 8,
            flip_h: false,
            flip_v: false,
        },
        // EdgeBottom: tile 2, V-flipped
        TileSpec {
            x: 16,
            y: 0,
            width: 8,
            height: 8,
            flip_h: false,
            flip_v: true,
        },
        // EdgeLeft: tile 3, unflipped
        TileSpec {
            x: 24,
            y: 0,
            width: 8,
            height: 8,
            flip_h: false,
            flip_v: false,
        },
        // EdgeRight: tile 3, H-flipped
        TileSpec {
            x: 24,
            y: 0,
            width: 8,
            height: 8,
            flip_h: true,
            flip_v: false,
        },
        // Fill: tile 0, unflipped
        TileSpec {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
            flip_h: false,
            flip_v: false,
        },
    ];
    let packed = pack_window_atlas(&strip, strip_w, strip_h, &specs).expect("packs cleanly");
    assert_eq!((packed.width, packed.height), (72, 8));
    for (i, role) in ROLES.into_iter().enumerate() {
        assert_eq!(
            packed.regions[role as usize],
            ((i * 8) as u32, 0, 8, 8),
            "{role:?} region"
        );
        let spec = specs[i];
        let expected_tile = (spec.x / 8) as u8;
        for row in 0..8u32 {
            for col in 0..8u32 {
                let ax = (i as u32) * 8 + col;
                let idx = ((row * packed.width + ax) * 4) as usize;
                let expected_x = if spec.flip_h { 7 - col } else { col } as u8;
                let expected_y = if spec.flip_v { 7 - row } else { row } as u8;
                assert_eq!(
                    &packed.pixels[idx..idx + 4],
                    &[expected_tile, expected_x, expected_y, 255],
                    "{role:?} at ({col}, {row})"
                );
            }
        }
    }
    // Out-of-bounds crop is rejected.
    let mut bad = specs;
    bad[0].x = 28;
    assert_eq!(pack_window_atlas(&strip, strip_w, strip_h, &bad), None);
}

#[test]
fn every_role_sits_at_its_own_index() {
    for (index, role) in ROLES.into_iter().enumerate() {
        assert_eq!(role as usize, index, "{role:?}");
    }
    assert_eq!(ROLES.len(), Role::ALL.len());
    for role in Role::ALL {
        assert!(ROLES.contains(&role), "{role:?}");
    }
}

#[test]
fn a_frame_covers_each_cell_once_with_its_role() {
    let (cols, rows) = (5, 4);
    let cells: Vec<(Role, i32, i32)> = nine_slice(cols, rows).collect();
    assert_eq!(cells.len(), (cols * rows) as usize);
    let at: BTreeSet<(i32, i32)> = cells.iter().map(|&(_, x, y)| (x, y)).collect();
    assert_eq!(at.len(), cells.len(), "no cell twice");
    for &(role, x, y) in &cells {
        let expected = match (x, y) {
            (0, 0) => Role::CornerTopLeft,
            (4, 0) => Role::CornerTopRight,
            (0, 3) => Role::CornerBottomLeft,
            (4, 3) => Role::CornerBottomRight,
            (_, 0) => Role::EdgeTop,
            (_, 3) => Role::EdgeBottom,
            (0, _) => Role::EdgeLeft,
            (4, _) => Role::EdgeRight,
            _ => Role::Fill,
        };
        assert_eq!(role, expected, "({x}, {y})");
    }
    // The fill first, the corners last: the order every window draws.
    assert_eq!(cells[0], (Role::Fill, 1, 1));
    assert_eq!(cells[cells.len() - 1], (Role::CornerBottomRight, 4, 3));
}

#[test]
fn window_line_recolor_skips_index_zero_and_leaves_unmatched_rgb_unchanged() {
    use psiv_data::color::cram_rgb;
    let mut baked = [0u16; 16];
    for (index, word) in baked.iter_mut().enumerate().skip(2) {
        *word = ((index as u16) << 1) | 0x0200;
    }
    // Index 0 and index 1 share black, as `Pal_Init_Line_3` does.
    let mut live = baked;
    live[0] = 0x0E00;
    live[1] = 0x000E;
    live[5] = 0x00E0;
    let line = super::WindowLine { baked, live };
    assert_eq!(line.recolor([0, 0, 0]), cram_rgb(0x000E));
    assert_eq!(line.recolor(cram_rgb(baked[5])), cram_rgb(0x00E0));
    assert_eq!(line.recolor(cram_rgb(baked[7])), cram_rgb(baked[7]));
    assert_eq!(line.recolor([12, 34, 56]), [12, 34, 56]);
}

#[test]
fn cram_words_and_unlit_line_cover_guild_lines_and_reject_off_ramp_colours() {
    use psiv_data::color::cram_rgb;
    let line_words = |line: u16| -> [u16; 16] {
        std::array::from_fn(|i| ((i as u16 & 7) << 1) | (((i as u16) >> 3) << 5) | (line << 9))
    };
    let done = line_words(1);
    let closed = line_words(3);
    assert_eq!(super::cram_words(&done.map(cram_rgb)), Some(done));
    assert_eq!(super::cram_words(&[[1, 0, 0]; 16]), None);
    assert_eq!(super::cram_words(&[[0, 0, 0]; 15]), None);

    let guild = psiv_data::GuildBoard {
        window: psiv_data::ShipWindow {
            id: 11,
            width: 16,
            height: 17,
            x: 16,
            y: 2,
        },
        names: Vec::new(),
        pending: String::new(),
        rows: Vec::new(),
        money: Vec::new(),
        font_line: line_words(2).map(cram_rgb).to_vec(),
        done_line: done.map(cram_rgb).to_vec(),
        closed_line: closed.map(cram_rgb).to_vec(),
    };
    assert_eq!(
        super::unlit_line(super::GUILD_DONE_LINE, Some(&guild)),
        Some(done)
    );
    assert_eq!(
        super::unlit_line(super::GUILD_CLOSED_LINE, Some(&guild)),
        Some(closed)
    );
    assert_eq!(super::unlit_line(super::WINDOW_LINE, Some(&guild)), None);
    assert_eq!(super::unlit_line(super::GUILD_DONE_LINE, None), None);
}

#[test]
fn clipping_preserves_the_original_roles_and_order() {
    for cols in 2..=8 {
        for rows in 2..=6 {
            for x in -2..=cols {
                for y in -2..=rows {
                    let xs = x..x + 3;
                    let ys = y..y + 2;
                    let expected =
                        nine_slice(cols, rows).filter(|(_, i, j)| xs.contains(i) && ys.contains(j));
                    let visible_cols = (0..cols).filter(|i| xs.contains(i)).count();
                    let visible_rows = (0..rows).filter(|j| ys.contains(j)).count();
                    let clipped: Vec<_> =
                        super::nine_slice_in(cols, rows, xs.clone(), ys.clone()).collect();
                    assert_eq!(clipped.len(), visible_cols * visible_rows);
                    assert!(
                        clipped.into_iter().eq(expected),
                        "{cols}x{rows} from {x},{y}"
                    );
                }
            }
        }
    }
}
