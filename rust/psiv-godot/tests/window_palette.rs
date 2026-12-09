//! The native windows' palette-line binding (#533, #622): every window node
//! draws its art through the [`WindowLine`] of the CRAM line its tiles name,
//! and a CRAM change reaches the art on that line and nothing else: line 2
//! for every window, and lines 1 and 3 for the Hunter's Guild board's
//! collected and closed rows. Imports the production module without starting
//! Godot; the pack-backed checks skip without a local pack.

#[expect(
    dead_code,
    reason = "imports production window_palette source without starting Godot"
)]
#[path = "../src/window_palette.rs"]
mod window_palette;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use psiv_data::color::cram_rgb;
use window_palette::{
    WINDOW_LINE, WINDOW_LINE_ROM, WindowFamily, WindowLine, WindowNode, cram_words, unlit_line,
};

/// A binding under test: the line a window draws with from `words`
/// (`Palette_Table_Buffer`), whether they are live, and the baked words.
type Binding<'a> = &'a dyn Fn(&[u16; 64], bool, &[u16]) -> Option<WindowLine>;

/// The production binding of `node`.
fn production(node: WindowNode) -> impl Fn(&[u16; 64], bool, &[u16]) -> Option<WindowLine> {
    move |words, live, baked| WindowLine::new(node.line(), words, live, baked, None)
}

/// A deliberately wrong binding: the window art on line 3.
fn on_line_3(words: &[u16; 64], live: bool, baked: &[u16]) -> Option<WindowLine> {
    let line: [u16; 16] = words[48..64].try_into().ok()?;
    let baked: [u16; 16] = baked.get(..16)?.try_into().ok()?;
    Some(WindowLine {
        baked,
        live: if live { line } else { baked },
    })
}

/// The line each node's tiles name, pinned here apart from the module:
/// `$C000` for every window, `$A000` for the guild's collected rows and
/// `$E000` for its closed ones (`Event_HuntersGuild`, [retired guild_pack](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/guild_pack.py)).
fn expected_line(node: WindowNode) -> usize {
    match node {
        WindowNode::JobDone => 1,
        WindowNode::JobClosed => 3,
        _ => 2,
    }
}

/// Every node some family draws through.
fn nodes() -> Vec<WindowNode> {
    let mut nodes: Vec<WindowNode> = Vec::new();
    for family in WindowFamily::ALL {
        for &node in family.nodes() {
            if !nodes.contains(&node) {
                nodes.push(node);
            }
        }
    }
    nodes
}

/// Sixteen distinct CRAM words for `line`: word `i` is `0BBB0GGG0RRR0` with
/// red `i & 7`, green `i >> 3` and blue the line number, so no two of the
/// 64 share a colour.
fn line_words(line: u16) -> [u16; 16] {
    std::array::from_fn(|i| {
        let i = i as u16;
        ((i & 7) << 1) | ((i >> 3) << 5) | (line << 9)
    })
}

fn cram() -> [u16; 64] {
    let mut words = [0; 64];
    for line in 0..4 {
        words[line * 16..line * 16 + 16].copy_from_slice(&line_words(line as u16));
    }
    words
}

fn rgba(word: u16, alpha: u8) -> [u8; 4] {
    let [r, g, b] = cram_rgb(word);
    [r, g, b, alpha]
}

/// Art baked in line 2's words: one opaque pixel per index 1-15, a hole of
/// index 3's colour (alpha 0), and a colour outside line 2 (line 0's word 9).
fn art(baked: &[u16; 16]) -> Vec<[u8; 4]> {
    let mut pixels: Vec<[u8; 4]> = (1..16).map(|i| rgba(baked[i], 255)).collect();
    pixels.push(rgba(baked[3], 0));
    pixels.push(rgba(line_words(0)[9], 255));
    pixels
}

/// The colour the window shader draws a pixel of baked art in: the live
/// colour at the first index 1-15 whose baked colour the pixel is, else
/// the pixel as it is, alpha kept. Index 0 is the VDP's transparent
/// colour and is never looked up.
fn line_colour(line: &WindowLine, rgba: [u8; 4]) -> [u8; 4] {
    let rgb = [rgba[0], rgba[1], rgba[2]];
    (1..16)
        .find(|&index| cram_rgb(line.baked[index]) == rgb)
        .map_or(rgba, |index| {
            let [r, g, b] = cram_rgb(line.live[index]);
            [r, g, b, rgba[3]]
        })
}

fn draw(line: &WindowLine, pixels: &[[u8; 4]]) -> Vec<[u8; 4]> {
    pixels
        .iter()
        .map(|&pixel| line_colour(line, pixel))
        .collect()
}

/// What goes wrong when `bind` draws art whose tiles name `bound` at rest,
/// after a change to word 5 of that line, after a change to each other
/// line, and with no live palette. At rest the art's line holds its baked
/// words, as line 2 does after a map load.
fn binding_failures(bind: Binding, bound: usize) -> Vec<&'static str> {
    let mut failures = Vec::new();
    let baked = line_words(2);
    let mut words = cram();
    words[bound * 16..bound * 16 + 16].copy_from_slice(&baked);
    let pixels = art(&baked);
    let Some(rest) = bind(&words, true, &baked) else {
        return vec!["no line"];
    };
    if draw(&rest, &pixels) != pixels {
        failures.push("at rest the art is not its baked colours");
    }

    let mut changed = words;
    changed[bound * 16 + 5] = 0x0EEE;
    let drawn = bind(&changed, true, &baked).map(|line| draw(&line, &pixels));
    let expected: Vec<[u8; 4]> = pixels
        .iter()
        .map(|&pixel| {
            if pixel[..3] == rgba(baked[5], 0)[..3] {
                rgba(0x0EEE, pixel[3])
            } else {
                pixel
            }
        })
        .collect();
    if drawn.as_ref() != Some(&expected) {
        failures.push("its line's change does not reach exactly its index");
    }

    for line in (0..4).filter(|&line| line != bound) {
        let mut other = words;
        for word in &mut other[line * 16..line * 16 + 16] {
            *word ^= 0x0222;
        }
        if bind(&other, true, &baked).map(|line| draw(&line, &pixels)) != Some(pixels.clone()) {
            failures.push("another line's change reaches the window");
            break;
        }
    }

    if bind(&changed, false, &baked).map(|line| draw(&line, &pixels)) != Some(pixels.clone()) {
        failures.push("with no live palette the art is not its baked colours");
    }
    failures
}

#[test]
fn every_window_node_draws_its_line_and_nothing_else() {
    for node in nodes() {
        assert_eq!(
            binding_failures(&production(node), expected_line(node)),
            Vec::<&str>::new(),
            "{node:?}"
        );
    }
}

/// The negative controls: the same checks reject line-2 art bound to line 3,
/// and the guild's collected rows drawn on line 2 (the baked colours the
/// board drew them over before #622) or on the closed rows' line.
#[test]
fn a_window_bound_to_another_line_is_rejected() {
    let wrong: [(Binding, usize); 3] = [
        (&on_line_3, WINDOW_LINE),
        (&production(WindowNode::JobBoard), 1),
        (&production(WindowNode::JobClosed), 1),
    ];
    for (bind, bound) in wrong {
        let failures = binding_failures(bind, bound);
        assert!(
            failures.contains(&"its line's change does not reach exactly its index"),
            "{failures:?}"
        );
        assert!(
            failures.contains(&"another line's change reaches the window"),
            "{failures:?}"
        );
    }
}

/// Off a live palette, the guild's rows keep the colours the pack carries
/// for their lines, and every other line keeps the baked words.
#[test]
fn with_no_live_palette_the_guild_rows_keep_the_guild_colours() {
    let colours = |line: u16| -> Vec<[u8; 3]> { line_words(line).map(cram_rgb).to_vec() };
    let guild = psiv_data::GuildBoard {
        window: psiv_data::ShipWindow {
            id: 0x0B,
            width: 20,
            height: 17,
            x: 16,
            y: 2,
        },
        names: Vec::new(),
        pending: String::new(),
        rows: Vec::new(),
        money: Vec::new(),
        font_line: colours(2),
        done_line: colours(1),
        closed_line: colours(3),
    };
    let baked = line_words(2);
    for node in nodes() {
        let line = node.line();
        let unlit = unlit_line(line, Some(&guild));
        let drawn = WindowLine::new(line, &[0; 64], false, &baked, unlit).expect("bound");
        let expected = match node {
            WindowNode::JobDone => line_words(1),
            WindowNode::JobClosed => line_words(3),
            _ => baked,
        };
        assert_eq!(drawn.live, expected, "{node:?}");
        assert_eq!(drawn.baked, baked, "{node:?}");
    }
    assert_eq!(unlit_line(1, None), None);
}

/// `cram_words` is `cram_rgb`'s inverse on every colour a word shows, and
/// refuses a colour off the ramps or a line that is not sixteen colours.
#[test]
fn cram_words_inverts_cram_rgb() {
    for word in (0..0x1000u16).filter(|word| word & !0x0EEE == 0) {
        let mut colours = [[0u8; 3]; 16];
        colours[7] = cram_rgb(word);
        assert_eq!(cram_words(&colours).map(|words| words[7]), Some(word));
    }
    let mut off = [[0u8; 3]; 16];
    off[3] = [1, 0, 0];
    assert_eq!(cram_words(&off), None);
    assert_eq!(cram_words(&[[0u8; 3]; 15]), None);
}

#[test]
fn the_shader_rule_keeps_alpha_and_never_looks_up_index_0() {
    let mut baked = line_words(2);
    // Index 0 and index 1 share black, as `Pal_Init_Line_3` does.
    baked[0] = 0;
    baked[1] = 0;
    let mut live = baked;
    live[0] = 0x0E00;
    live[1] = 0x000E;
    let line = WindowLine { baked, live };
    assert_eq!(line_colour(&line, [0, 0, 0, 255]), rgba(0x000E, 255));
    assert_eq!(line_colour(&line, [0, 0, 0, 0]), rgba(0x000E, 0));
    assert_eq!(line_colour(&line, rgba(baked[7], 128)), rgba(baked[7], 128));
    // Fewer than sixteen baked words, or no such line: no binding.
    assert_eq!(WindowLine::new(2, &cram(), true, &baked[..15], None), None);
    assert_eq!(WindowLine::new(4, &cram(), true, &baked, None), None);
}

/// Each family's nodes and their lines: the choice is part of the message
/// box's draw list, the guild board draws a layer per row line, and the
/// destination screen's windows are a layer apart from its map.
#[test]
fn each_window_family_is_drawn_by_nodes_carrying_their_lines() {
    let nodes: Vec<(WindowFamily, Vec<(WindowNode, usize)>)> = WindowFamily::ALL
        .iter()
        .map(|&family| {
            let nodes = family.nodes().iter().map(|&node| (node, node.line()));
            (family, nodes.collect())
        })
        .collect();
    assert_eq!(
        nodes,
        [
            (WindowFamily::Dialogue, vec![(WindowNode::Dialogue, 2)]),
            (WindowFamily::Choice, vec![(WindowNode::Dialogue, 2)]),
            (WindowFamily::Camp, vec![(WindowNode::Camp, 2)]),
            (WindowFamily::Shop, vec![(WindowNode::Shop, 2)]),
            (
                WindowFamily::JobBoard,
                vec![
                    (WindowNode::JobBoard, 2),
                    (WindowNode::JobDone, 1),
                    (WindowNode::JobClosed, 3),
                ]
            ),
            (
                WindowFamily::Destination,
                vec![(WindowNode::Destination, 2)]
            ),
            (WindowFamily::WorldMap, vec![(WindowNode::WorldMap, 2)]),
        ]
    );
}

// The pack
// ---------------------------------------------------------------------------

fn pack() -> Option<&'static Path> {
    static PACK: OnceLock<Option<PathBuf>> = OnceLock::new();
    PACK.get_or_init(|| {
        let pack = psiv_testkit::runtime_pack("manifest.json");
        if pack.is_none() {
            eprintln!("runtime pack not present; skipping");
        }
        pack
    })
    .as_deref()
}

fn json(pack: &Path, file: &str) -> serde_json::Value {
    let bytes = std::fs::read(pack.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
    serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("{file}: {e}"))
}

/// An indexed PNG's `PLTE` colours.
fn plte(path: &Path) -> Vec<[u8; 3]> {
    let data = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut at = 8;
    while at + 8 <= data.len() {
        let size = u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
        if &data[at + 4..at + 8] == b"PLTE" {
            let (colours, _) = data[at + 8..at + 8 + size].as_chunks::<3>();
            return colours.to_vec();
        }
        at += size + 12;
    }
    panic!("{} has no palette", path.display());
}

/// Every PNG a family draws, with the CRAM line its pack record names: the
/// art's sixteen colours sit at `16 * line` in its palette when the PNG is
/// laid out by CRAM slot (the STATUS portraits), at 0 otherwise.
fn family_art(pack: &Path, family: WindowFamily) -> Vec<(String, usize, bool)> {
    let window = json(pack, "dialogue/window.json");
    let line = |record: &serde_json::Value| {
        record["cram_line"]
            .as_u64()
            .unwrap_or_else(|| panic!("no cram_line in {record}")) as usize
    };
    let window_line = line(&window["palette"]);
    let strip = window["png"].as_str().unwrap().to_owned();
    let mut art = vec![(strip, window_line, false)];
    match family {
        WindowFamily::Dialogue => {
            let font = json(pack, "dialogue/font.json");
            art.push((font["png"].as_str().unwrap().to_owned(), window_line, false));
            art.push((
                window["scroll_arrow"]["png"].as_str().unwrap().to_owned(),
                window_line,
                false,
            ));
            let portraits = json(pack, "dialogue/portraits.json");
            let portrait_line = line(&portraits["palette"]);
            for portrait in portraits["portraits"].as_array().unwrap() {
                art.push((
                    portrait["png"].as_str().unwrap().to_owned(),
                    portrait_line,
                    false,
                ));
            }
        }
        // The guild board, the destination windows, and the world map's label
        // box draw the strip's words and the menu font; the board's rows on
        // lines 1 and 3 are the same font's tiles.
        WindowFamily::Choice
        | WindowFamily::JobBoard
        | WindowFamily::Destination
        | WindowFamily::WorldMap => {
            art.push(("dialogue/menu_font.png".to_owned(), window_line, false));
        }
        WindowFamily::Camp => {
            art.push(("dialogue/menu_font.png".to_owned(), window_line, false));
            let characters = json(pack, "battle/characters.json");
            for character in characters["characters"].as_array().unwrap() {
                let portrait = &character["status_portrait"];
                if portrait.is_object() {
                    art.push((
                        portrait["png"].as_str().unwrap().to_owned(),
                        line(portrait),
                        true,
                    ));
                }
            }
        }
        WindowFamily::Shop => {
            art.push(("dialogue/menu_font.png".to_owned(), window_line, false));
            for portrait in json(pack, "shops.json")["portraits"].as_array().unwrap() {
                art.push((
                    portrait["png"].as_str().unwrap().to_owned(),
                    line(portrait),
                    false,
                ));
            }
        }
    }
    art
}

/// Every family's art is baked in the words the window shader is given as
/// `baked` (`Pal_Init_Line_3`), on the line the binding reads, and those
/// words' colours 1-15 are distinct, so each pixel finds its own index.
#[test]
fn every_family_draws_art_baked_in_the_bound_line() {
    let Some(pack) = pack() else {
        return;
    };
    let data = psiv_data::GameData::load(pack).expect("pack loads");
    let baked = data
        .scene_palettes()
        .words(WINDOW_LINE_ROM)
        .expect("the pack carries Pal_Init_Line_3");
    let colours: Vec<[u8; 3]> = baked.iter().take(16).map(|&w| cram_rgb(w)).collect();
    assert_eq!(colours.len(), 16);
    let distinct: BTreeSet<[u8; 3]> = colours[1..].iter().copied().collect();
    assert_eq!(distinct.len(), 15, "line 2's colours 1-15 must be distinct");

    let mut seen = 0;
    for family in WindowFamily::ALL {
        let art = family_art(pack, family);
        assert!(art.len() >= 2, "{family:?} draws no art");
        for (png, line, by_slot) in art {
            assert_eq!(line, WINDOW_LINE, "{family:?} {png} is on line {line}");
            let palette = plte(&pack.join(&png));
            let start = if by_slot { line * 16 } else { 0 };
            assert_eq!(
                palette.get(start..start + 16),
                Some(colours.as_slice()),
                "{family:?} {png} is not baked in Pal_Init_Line_3"
            );
            seen += 1;
        }
    }
    assert!(seen > 30, "only {seen} PNGs checked");
}

/// After the field boot's map load, line 2 holds the words the art is baked
/// in, so the windows draw their baked colours at rest; line 3, where the
/// wrong binding reads, does not.
#[test]
fn a_map_load_puts_the_baked_words_on_the_bound_line() {
    let Some(pack) = pack() else {
        return;
    };
    let data = psiv_data::GameData::load(pack).expect("pack loads");
    let baked = data
        .scene_palettes()
        .words(WINDOW_LINE_ROM)
        .expect("the pack carries Pal_Init_Line_3")
        .to_vec();
    let session = psiv_runtime::Session::start(data)
        .field()
        .expect("field boots");
    let view = session.runtime().cram();
    assert!(view.live, "the field boot's map has a live palette");
    let line = WindowLine::new(WINDOW_LINE, &view.words, view.live, &baked, None).expect("bound");
    assert_eq!(
        line.live, line.baked,
        "the windows are not their baked colours at rest"
    );
    let wrong = on_line_3(&view.words, view.live, &baked).expect("bound");
    assert_ne!(
        wrong.live, wrong.baked,
        "line 3 holds the window colours too"
    );
}

/// At the guild, the live CRAM's lines 1 and 3 hold the colours the pack
/// carries for the board's collected and closed rows, so the board drawn
/// from the live palette shows them at rest, as it did baked; and the
/// debug fixture (`PSIV_DEBUG_EVENT=0x66`) has a row in each colour.
#[test]
fn the_guild_map_puts_the_row_colours_on_lines_1_and_3() {
    let Some(pack) = pack() else {
        return;
    };
    let data = psiv_data::GameData::load(pack).expect("pack loads");
    let guild = data.guild().expect("the pack carries the guild").clone();
    let baked = data
        .scene_palettes()
        .words(WINDOW_LINE_ROM)
        .expect("the pack carries Pal_Init_Line_3")
        .to_vec();
    let session = psiv_runtime::scene_fixture(data, 0x66, psiv_core::StepFrames::default())
        .expect("a guild fixture")
        .expect("the guild fixture starts");
    let runtime = session.runtime();
    assert_eq!(runtime.map_id().0, 0x57, "the fixture stands in the guild");
    let view = runtime.cram();
    assert!(view.live, "the guild map has a live palette");
    for (node, colours) in [
        (WindowNode::JobDone, &guild.done_line),
        (WindowNode::JobClosed, &guild.closed_line),
        (WindowNode::JobBoard, &guild.font_line),
    ] {
        let line = node.line();
        let drawn = WindowLine::new(
            line,
            &view.words,
            view.live,
            &baked,
            unlit_line(line, Some(&guild)),
        )
        .expect("bound");
        let shown: Vec<[u8; 3]> = drawn.live.iter().map(|&word| cram_rgb(word)).collect();
        assert_eq!(&shown, colours, "{node:?} at rest");
        assert_eq!(
            cram_words(colours).map(|words| words.map(cram_rgb).to_vec()),
            Some(colours.clone())
        );
    }
    let jobs: Vec<psiv_core::GuildJob> = guild
        .rows
        .iter()
        .zip(&guild.money)
        .map(|(row, &money)| psiv_core::GuildJob::from_row(*row, money))
        .collect();
    let jobs: psiv_core::GuildJobs = jobs.try_into().expect("eight jobs");
    let game = runtime.game();
    let colours: Vec<psiv_core::JobColour> = (0..8)
        .map(|row| {
            psiv_core::job_row(&jobs, row, |flag| {
                game.is_set(psiv_core::Flag::event(u16::from(flag)))
            })
            .colour
        })
        .collect();
    for colour in [
        psiv_core::JobColour::Done,
        psiv_core::JobColour::Open,
        psiv_core::JobColour::Closed,
    ] {
        assert!(
            colours.contains(&colour),
            "no {colour:?} row in {colours:?}"
        );
    }
}
