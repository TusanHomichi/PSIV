//! The cartridge's palette arithmetic on 16-bit CRAM words: one owner for every
//! tone, flash and fade step a scene applies to `Palette_Table_Buffer`
//! (`$FFFFFB00`, 64 words) and its copy `Palette_Table_Buffer_2` (`$FFFFFB80`).
//!
//! A Genesis CRAM word is `----bbb-ggg-rrr-`: red in bits 1-3, green in 5-7,
//! blue in 9-11. Each routine here is transcribed from the US image with its own
//! width, masks and wrap: a component that a routine steps past zero borrows
//! from the bits above it exactly as `subq.w`/`subi.w` does, and the result is
//! kept, not clamped. The functions are pure; the runtime's CRAM model
//! (`psiv-runtime/src/cram.rs`) decides when each runs. Source notes and the
//! byte checks are in `docs/scenes/SCENE_PRESENTATION.md`, "CRAM state".

mod ending;

pub use ending::{
    RampStep, WordLoop, credits_ramp_frames, credits_ramp_rows, eighth_phase, staff_roll_fade_in,
    staff_roll_fade_out,
};

/// Words in `Palette_Table_Buffer`: four lines of sixteen.
pub const PALETTE_WORDS: usize = 64;

/// The word `Pal_IncreaseTone` leaves alone (`cmpi.w #$EEE, d1`).
const WHITE: u16 = 0x0EEE;

/// `SFXID_Tandle` (`$078F16` in `Cutscene_ProfoundDarkness`'s `loc_78ECE`).
pub const SFX_TANDLE: u8 = 0xCE;

/// Outcome of one pass of `Cutscene_ProfoundDarkness`'s `loc_78ECE` flash loop
/// (`$078EE8..$078F31`, US `revision > 0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfoundDarknessStep {
    /// Whether `d6 < 8` after `subq.w #1, d6`, applying the `$0222` flash to
    /// word 0 and `Palette_Line_2` (words 16..32).
    pub flashed: bool,
    /// Whether `d6 == 7` on this pass (`$078F12..$078F1D`), requesting
    /// [`SFX_TANDLE`].
    pub play_tandle: bool,
}

/// One pass of `Cutscene_ProfoundDarkness`'s `loc_78ECE` countdown/flash body
/// (`$078EE8..$078F31`, US `revision > 0`):
///
/// 1. `subq.w #1, d6`; if `d6 >= 8` (`cmpi.w #8, d6` / `bcc.s`), returns with
///    no palette write, sound, or RNG draw.
/// 2. Otherwise (`d6` in `0..=7`), adds `$0222` (unmasked 16-bit wrapping
///    `addi.w #$222, (Palette_Table_Buffer).w`) to word 0 and adds
///    `$0222_0222` masked with `$0EEE_0EEE` to each of the eight longwords of
///    `Palette_Line_2` (`words[16..32]`), leaving words `1..16` and `32..64`
///    untouched.
/// 3. Requests [`SFX_TANDLE`] when `d6 == 7`.
/// 4. When `d6 == 0`, draws once from `rolls` (`UpdateRNGSeed2`, `$04239E`)
///    and reloads `d6 = (roll & 0x7F) + 9` (`9..=136`).
pub fn profound_darkness_flash_step(
    countdown: &mut u16,
    words: &mut [u16; PALETTE_WORDS],
    rolls: &mut impl crate::battle::Rolls,
) -> ProfoundDarknessStep {
    *countdown = countdown.wrapping_sub(1);
    if *countdown >= 8 {
        return ProfoundDarknessStep {
            flashed: false,
            play_tandle: false,
        };
    }
    words[0] = words[0].wrapping_add(0x0222);
    for pair in words[16..32].as_chunks_mut::<2>().0 {
        let long = ((u32::from(pair[0]) << 16) | u32::from(pair[1])).wrapping_add(0x0222_0222)
            & 0x0EEE_0EEE;
        pair[0] = (long >> 16) as u16;
        pair[1] = long as u16;
    }
    let play_tandle = *countdown == 7;
    if *countdown == 0 {
        *countdown = (rolls.next_roll() & 0x007F).wrapping_add(9);
    }
    ProfoundDarknessStep {
        flashed: true,
        play_tandle,
    }
}

/// Whether a palette step that reads `Main_Frame_Count` runs this frame:
/// `move.w (Main_Frame_Count).w, d0` / `andi.w #3, d0` / `bne` in
/// `Pal_IncreaseTone` (`$058608`), `loc_58666` and both recovery flashes
/// (`$06D3BA`, `$06D40A`).
#[must_use]
pub const fn tone_phase(main_frame_count: u16) -> bool {
    main_frame_count & 3 == 0
}

/// `Pal_IncreaseTone` (`$058608..$058665`) on one word: each component up by
/// one level, a component that wraps out of its field becoming `$E`; `$EEE`
/// itself is skipped. `addq.w #2` / `andi.w #$E` / `bne` / `move.w #$E` for red,
/// the same with `#$20`/`#$E0` and `#$200`/`#$E00`; bits outside the three
/// fields are dropped by the `or.w` rebuild.
#[must_use]
pub const fn increase_tone(word: u16) -> u16 {
    if word == WHITE {
        return word;
    }
    let mut red = word.wrapping_add(0x0002) & 0x000E;
    if red == 0 {
        red = 0x000E;
    }
    let mut green = word.wrapping_add(0x0020) & 0x00E0;
    if green == 0 {
        green = 0x00E0;
    }
    let mut blue = word.wrapping_add(0x0200) & 0x0E00;
    if blue == 0 {
        blue = 0x0E00;
    }
    red | green | blue
}

/// `loc_58666` (`$058666..$0586CB`) on one word: for red, then green, then
/// blue, when the component differs from `target`'s, `subq.w #2`/`subi.w
/// #$20`/`subi.w #$200` on the whole word. Each test re-reads the word the
/// previous one wrote, and a component below its target borrows from the
/// fields above it.
#[must_use]
pub const fn restore_tone(word: u16, target: u16) -> u16 {
    let mut word = word;
    if word & 0x000E != target & 0x000E {
        word = word.wrapping_sub(0x0002);
    }
    if word & 0x00E0 != target & 0x00E0 {
        word = word.wrapping_sub(0x0020);
    }
    if word & 0x0E00 != target & 0x0E00 {
        word = word.wrapping_sub(0x0200);
    }
    word
}

/// `loc_6D3BA` (`$06D3BA..$06D409`), `Event_Recovery`'s brightening flash, on one
/// word: red and green each up one level unless already `$E`; blue is masked
/// and kept (`andi.w #$E00, d3` with no add).
#[must_use]
pub const fn flash_brighten(word: u16) -> u16 {
    let mut red = word & 0x000E;
    if red != 0x000E {
        red += 0x0002;
    }
    let mut green = word & 0x00E0;
    if green != 0x00E0 {
        green += 0x0020;
    }
    red | green | (word & 0x0E00)
}

/// `loc_6D40A` (`$06D40A..$06D467`), the flash back, on one word: red and green
/// each down one level while they differ from `target`'s; blue is masked and
/// kept. The step is on the masked component, so one already at zero becomes
/// `$FFFE`/`$FFE0` and its high bits survive the `or.w` rebuild.
#[must_use]
pub const fn flash_restore(word: u16, target: u16) -> u16 {
    let mut red = word & 0x000E;
    if red != target & 0x000E {
        red = red.wrapping_sub(0x0002);
    }
    let mut green = word & 0x00E0;
    if green != target & 0x00E0 {
        green = green.wrapping_sub(0x0020);
    }
    red | green | (word & 0x0E00)
}

/// One pass of `PalFadeOut_ClrSpriteTbl` (`$04223E`) and `Pal_VariableFadeOut`
/// (`$05B168`) on one word: each of the four nibbles down by one unless zero
/// (`moveq #3, d5` / `rol.w #4`).
#[must_use]
pub const fn fade_out_step(word: u16) -> u16 {
    let mut d0 = word;
    let mut nibble = 0;
    while nibble < 4 {
        // `andi.w #$F, d1` / `beq.s` / `subq.w #1, d1`: a zero nibble stays.
        let d1 = (d0 & 0x000F).saturating_sub(1);
        d0 &= 0xFFF0;
        d0 |= d1;
        d0 = d0.rotate_left(4);
        nibble += 1;
    }
    d0
}

/// One pass of `Pal_FadeIn` (`$0421D4`) and `Pal_VariableFadeIn` (`$05B1B8`) on
/// one word: each nibble that differs from `target`'s goes up by one. A nibble
/// at `$F` carries into the next one (`addq.w #1, d2` / `or.w d2, d0` with no
/// mask), as the cartridge does. The flag is the pass's `st d5`.
#[must_use]
pub const fn fade_in_step(word: u16, target: u16) -> (u16, bool) {
    let mut d0 = word;
    let mut d1 = target;
    let mut changed = false;
    let mut nibble = 0;
    while nibble < 4 {
        let d2 = d0 & 0x000F;
        if d2 != d1 & 0x000F {
            changed = true;
            d0 = (d0 & 0xFFF0) | (d2 + 1);
        }
        d0 = d0.rotate_right(4);
        d1 = d1.rotate_right(4);
        nibble += 1;
    }
    (d0, changed)
}

/// One stage of `Pal_VariableFadeToRed` (`$05B2BE`) on one word: blue down one
/// level while `$F00` is non-zero, then green while `$F0` is; red is kept. The
/// test masks four bits and the step is two levels' worth of one, so an odd
/// field borrows.
#[must_use]
pub const fn fade_to_red_step(word: u16) -> u16 {
    let mut word = word;
    if word & 0x0F00 != 0 {
        word = word.wrapping_sub(0x0200);
    }
    if word & 0x00F0 != 0 {
        word = word.wrapping_sub(0x0020);
    }
    word
}

/// One stage of `Pal_VariableFadeFromRed` (`$05B30E`) on one word: blue, then
/// green, up one level while it differs from `target`'s.
#[must_use]
pub const fn fade_from_red_step(word: u16, target: u16) -> u16 {
    let mut word = word;
    if word & 0x0F00 != target & 0x0F00 {
        word = word.wrapping_add(0x0200);
    }
    if word & 0x00F0 != target & 0x00F0 {
        word = word.wrapping_add(0x0020);
    }
    word
}

/// The stages `Pal_VariableFadeToRed`/`FromRed` run: `moveq #7, d0` / `dbf`.
pub const RED_FADE_STAGES: u16 = 8;

/// Frames a `dbf` wait on a count of `count` spends: one more than the count.
#[must_use]
pub const fn dbf_frames(count: u8) -> u16 {
    count as u16 + 1
}

/// How many passes `Pal_VariableFadeOut` makes over `words` before its
/// `tst.w d7` finds every word zero: the largest nibble, or one pass when
/// the palette is already black. Each nibble falls one level a pass and stops
/// at zero ([`fade_out_step`]), independently of every other.
#[must_use]
pub fn variable_fade_out_passes(words: &[u16]) -> u16 {
    let largest = words
        .iter()
        .flat_map(|&word| [word & 0xF, (word >> 4) & 0xF, (word >> 8) & 0xF, word >> 12])
        .max()
        .unwrap_or(0);
    largest.max(1)
}

/// How many passes `Pal_VariableFadeIn` makes from black toward `target`: one
/// per level of the largest nibble, and the last that changes nothing.
#[must_use]
pub fn variable_fade_in_passes(target: &[u16]) -> u16 {
    fade_passes(target.iter().map(|&goal| (0, goal)))
}

/// How many passes `Pal_VariableFadeToPal2` (`$05B26E`) makes from `words`
/// toward `target`, the last being the one that changes nothing. Words past
/// the shorter list's end take no part.
#[must_use]
pub fn variable_fade_to_passes(words: &[u16], target: &[u16]) -> u16 {
    fade_passes(words.iter().copied().zip(target.iter().copied()))
}

/// The fade loop's pass count over `(word, goal)` pairs. Each word moves on
/// its own ([`fade_in_step`]) and, once a pass leaves it be, stays put; so
/// the loop runs as many passes as its slowest word changes in, plus the one
/// that changes nothing. A carry out of a `$F` nibble can keep a word from
/// ever matching: the cartridge would spin forever, the model stops at
/// `u16::MAX` passes.
fn fade_passes(pairs: impl Iterator<Item = (u16, u16)>) -> u16 {
    const LIMIT: u16 = u16::MAX - 1;
    let mut slowest = 0u16;
    for (mut word, goal) in pairs {
        let mut changes = 0u16;
        while changes < LIMIT {
            let (next, moved) = fade_in_step(word, goal);
            if !moved {
                break;
            }
            word = next;
            changes += 1;
        }
        slowest = slowest.max(changes);
    }
    slowest + 1
}

/// Frames `Pal_VariableFadeOut` spends with `delay` in `$FFFFED52`: each pass
/// waits `delay + 1` VBlanks (`move.b ($FFFFED52).w, d0` / `dbf`).
#[must_use]
pub fn variable_fade_out_frames(words: &[u16], delay: u8) -> u16 {
    variable_fade_out_passes(words).saturating_mul(dbf_frames(delay))
}

/// Frames `Pal_VariableFadeIn` spends toward `target`: `VDP_EnableDisplay`'s
/// one `VInt_Prepare`, then `delay + 1` per pass.
#[must_use]
pub fn variable_fade_in_frames(target: &[u16], delay: u8) -> u16 {
    1u16.saturating_add(variable_fade_in_passes(target).saturating_mul(dbf_frames(delay)))
}

/// The `(first, second)` palette words each pass of a
/// [`crate::PresentationOp::PaletteCycleFromTable`] writes, read from `words`, the
/// big-endian words from its `source_rom_addr` on (the pack's copy). `None`
/// when `words` ends before a read the cartridge makes, or when a pass finds
/// no non-negative word to write (the cartridge would loop forever).
#[must_use]
pub fn palette_cycle_writes(words: &[u16], second_skip: u8, steps: u8) -> Option<Vec<(u16, u16)>> {
    if !second_skip.is_multiple_of(2) {
        return None;
    }
    let skip = usize::from(second_skip / 2);
    let mut writes = Vec::with_capacity(usize::from(steps));
    let mut next = 0usize;
    for _ in 0..steps {
        let mut restarted = false;
        let first = loop {
            let word = *words.get(next)?;
            next += 1;
            if word & 0x8000 == 0 {
                break word;
            }
            if restarted {
                return None;
            }
            restarted = true;
            next = 0;
        };
        let second = *words.get(next + skip)?;
        writes.push((first, second));
    }
    Some(writes)
}

/// The three words each step of `Event_ZioFortBarrier`'s ramp (`loc_6ED4E`,
/// `$06ED4E..$06ED6B`) writes to `$2(a1)`, `$4(a1)` and `$6(a1)`: `move.w
/// (a2)+`, then `$C(a2)` and `$1A(a2)` from the advanced pointer, so step `n`
/// reads table words `n`, `n + 7` and `n + 14`. `None` when `words` is short.
#[must_use]
pub fn palette_ramp_writes(words: &[u16], steps: u8) -> Option<Vec<[u16; 3]>> {
    (0..usize::from(steps))
        .map(|n| Some([*words.get(n)?, *words.get(n + 7)?, *words.get(n + 14)?]))
        .collect()
}

/// One frame of `loc_70638` (`$070638..$070671`), the Le Roof scenes' colour
/// cycle: on a frame whose `Main_Frame_Count & 3` is zero ([`tone_phase`]),
/// the index byte `$FFFFECF3` restarts at 0 once it is `entries` or more
/// (`cmpi.b #$B` / `bcs` / `clr.b`, unsigned), table word `index` and the word
/// `entries` on from it (`move.w (a2,d0.w)` and `$16(a2,d0.w)`, `$16` bytes
/// being `$B` words) are the two words the cycle writes, and the index steps
/// (`addq.b #1`). Other frames write nothing and leave the index. `None` also
/// when `table` ends before a read the cartridge makes; the index is then
/// left alone.
#[must_use]
pub fn counter_cycle_step(
    main_frame_count: u16,
    index: &mut u8,
    entries: u8,
    table: &[u16],
) -> Option<[u16; 2]> {
    if !tone_phase(main_frame_count) {
        return None;
    }
    let at = if *index >= entries { 0 } else { *index };
    let first = *table.get(usize::from(at))?;
    let second = *table.get(usize::from(at) + usize::from(entries))?;
    *index = at.wrapping_add(1);
    Some([first, second])
}

/// The words `loc_705D6`'s pass `pass` (from 0) of `passes` lights
/// (`$0705D6..$070625`): `d0` starts at 0 and steps after each pass whose
/// `dbf` counter `d7` (`passes - 1` down to 0) has its low three bits clear
/// (`andi.w #7, d6` / `bne`), and a pass lights `d0 + 1` words.
#[must_use]
pub fn grow_in_lit(passes: u16, pass: u16) -> usize {
    let stepped = (0..pass.min(passes))
        .filter(|&done| (passes - 1 - done) & 7 == 0)
        .count();
    stepped + 1
}

/// What one pass of `loc_705D6` leaves in the `table.len()` words from
/// `Palette_Table_Buffer+4`: every word black (`move.w d2, (a1)+` with `d2`
/// zero, `moveq #8, d1` / `dbf`), then the table's last `lit` words over the
/// first `lit` (`lea (a0, (8 - d0) * 2)` / `move.w (a0)+, (a1)+`, `d0 + 1`
/// words). `None` when `lit` is more than the table holds, a read before the
/// table the cartridge never makes.
#[must_use]
pub fn grow_in_words(table: &[u16], lit: usize) -> Option<Vec<u16>> {
    let from = table.len().checked_sub(lit)?;
    let mut words = vec![0; table.len()];
    words[..lit].copy_from_slice(&table[from..]);
    Some(words)
}

/// `FieldObj_ReFaze` (`$0501C6`, `loc_50246` `$050246..$050285`): starting
/// from `$1C(a4) = $48` (72) and decrementing once per `Field_UpdateObjects`
/// pass, while `counter > $16` (22) and `counter <= $48` (72) (`cmpi.w #$16` /
/// `bls`, `cmpi.w #$48` / `bhi`), `loc_50246` writes white (`$0EEE`) to
/// `Palette_Table_Buffer+$6C` (words 54..60) when `btst #1, $1D(a4)` is zero
/// (`counter & 2 == 0`), and the six field words when bit 1 is set. Passes
/// outside `($16, $48]` leave CRAM untouched (`None`).
#[must_use]
pub const fn refaze_flash_white(counter: u16) -> Option<bool> {
    if counter > 0x16 && counter <= 0x48 {
        Some(counter & 2 == 0)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The allocating pass loops these counts replaced, kept as the reference.
    fn reference_fade_out_passes(words: &[u16]) -> u16 {
        let mut words = words.to_vec();
        let mut passes = 0u16;
        loop {
            passes += 1;
            let mut any = 0u16;
            for word in &mut words {
                *word = fade_out_step(*word);
                any |= *word;
            }
            if any == 0 {
                return passes;
            }
        }
    }

    fn reference_fade_to_passes(words: &[u16], target: &[u16]) -> u16 {
        let mut words = words.to_vec();
        let mut passes = 0u16;
        loop {
            passes += 1;
            let mut changed = false;
            for (word, &goal) in words.iter_mut().zip(target) {
                let (next, moved) = fade_in_step(*word, goal);
                *word = next;
                changed |= moved;
            }
            if !changed || passes == u16::MAX {
                return passes;
            }
        }
    }

    /// Every single word, faded out and in from black, agrees with the loop.
    #[test]
    fn single_word_pass_counts_match_the_pass_loop_exhaustively() {
        for word in 0..=u16::MAX {
            assert_eq!(
                variable_fade_out_passes(&[word]),
                reference_fade_out_passes(&[word]),
                "out {word:#06x}"
            );
            assert_eq!(
                variable_fade_in_passes(&[word]),
                reference_fade_to_passes(&[0], &[word]),
                "in {word:#06x}"
            );
        }
        assert_eq!(variable_fade_out_passes(&[]), 1);
        assert_eq!(variable_fade_in_passes(&[]), 1);
    }

    /// Whole palettes, `$F` carries, the `u16::MAX` cap and the `zip`
    /// truncation agree with the loop.
    #[test]
    fn palette_pass_counts_match_the_pass_loop() {
        // A fixed LCG, so the sample is the same every run.
        let mut seed = 0x2A6D_365Bu32;
        let mut next = || {
            seed = seed.wrapping_mul(0x41C6_4E6D).wrapping_add(0x3039);
            (seed >> 16) as u16
        };
        for _ in 0..512 {
            let words: Vec<u16> = (0..16).map(|_| next()).collect();
            let target: Vec<u16> = (0..16).map(|_| next() & 0x0EEE).collect();
            assert_eq!(
                variable_fade_out_passes(&words),
                reference_fade_out_passes(&words)
            );
            assert_eq!(
                variable_fade_in_passes(&target),
                reference_fade_to_passes(&[0; 16], &target)
            );
            // Toward a lower goal, nibbles overshoot and carry.
            let low: Vec<u16> = target.iter().map(|&w| w & 0x0333).collect();
            let start: Vec<u16> = words.iter().map(|&w| w & 0x0EEE).collect();
            assert_eq!(
                variable_fade_to_passes(&start, &low),
                reference_fade_to_passes(&start, &low)
            );
        }
        for (word, goal) in [(0x000F, 0x0000), (0x00F0, 0x0010), (0x0F0F, 0x0101)] {
            assert_eq!(
                variable_fade_to_passes(&[word], &[goal]),
                reference_fade_to_passes(&[word], &[goal]),
                "{word:#06x} -> {goal:#06x}"
            );
        }
        // `$FFFF` toward black carries round the word forever: the cap.
        assert_eq!(variable_fade_to_passes(&[0xFFFF], &[0]), u16::MAX);
        assert_eq!(reference_fade_to_passes(&[0xFFFF], &[0]), u16::MAX);
        // Extra words past the target's end take no part.
        assert_eq!(variable_fade_to_passes(&[0, 0x0FFF], &[0x0002]), 3);
        assert_eq!(reference_fade_to_passes(&[0, 0x0FFF], &[0x0002]), 3);
    }

    // Expected values are worked by hand from the instruction listings cited
    // on each function, not produced by the functions.

    #[test]
    fn increase_tone_steps_each_component_and_caps_at_e() {
        // r=2,g=4,b=6 -> 4,6,8.
        assert_eq!(increase_tone(0x0642), 0x0864);
        // r=$C -> $E; g=$E stays $E (wrap -> cap); b=0 -> 2.
        assert_eq!(increase_tone(0x00EC), 0x02EE);
        // Already white is skipped, even its odd bits are not touched.
        assert_eq!(increase_tone(0x0EEE), 0x0EEE);
        // Black climbs to $222.
        assert_eq!(increase_tone(0x0000), 0x0222);
        // A high bit is dropped by the rebuild.
        assert_eq!(increase_tone(0x8000), 0x0222);
    }

    #[test]
    fn restore_tone_borrows_from_the_whole_word() {
        // $EEE toward $246: every component one level down.
        assert_eq!(restore_tone(0x0EEE, 0x0246), 0x0CCC);
        // Equal components are left alone.
        assert_eq!(restore_tone(0x0246, 0x0246), 0x0246);
        // Red at 0 with a target of 2: $0000 - 2 = $FFFE. Green of $FFFE is $E0
        // (target 0): - $20 = $FFDE. Blue of $FFDE is $E00: - $200 = $FDDE.
        assert_eq!(restore_tone(0x0000, 0x0002), 0xFDDE);
    }

    #[test]
    fn the_flashes_leave_blue_alone() {
        assert_eq!(flash_brighten(0x0246), 0x0268);
        assert_eq!(flash_brighten(0x0EEE), 0x0EEE);
        assert_eq!(flash_brighten(0x0E0C), 0x0E2E);
        assert_eq!(flash_restore(0x0268, 0x0246), 0x0246);
        // Masked red 0 toward 2: $FFFE, ored with green $20 and blue $200.
        assert_eq!(flash_restore(0x0220, 0x0002), 0xFFFE);
    }

    #[test]
    fn fades_step_nibbles() {
        assert_eq!(fade_out_step(0x0EEE), 0x0DDD);
        assert_eq!(fade_out_step(0x0102), 0x0001);
        assert_eq!(fade_in_step(0x0000, 0x0246), (0x0111, true));
        assert_eq!(fade_in_step(0x0246, 0x0246), (0x0246, false));
        // A $F nibble that differs carries into the nibble above, which then
        // differs too: $F -> $10, ror -> $0001, its 1 -> 2, ror -> $2000,
        // two more rotations -> $0020.
        assert_eq!(fade_in_step(0x000F, 0x0000), (0x0020, true));
        assert_eq!(fade_to_red_step(0x0EEE), 0x0CCE);
        assert_eq!(fade_to_red_step(0x000E), 0x000E);
        assert_eq!(fade_from_red_step(0x000E, 0x0EEE), 0x022E);
    }

    #[test]
    fn variable_fade_lengths_follow_the_largest_nibble() {
        // $EEE: fourteen passes out; fifteen in (the last changes nothing).
        assert_eq!(variable_fade_out_passes(&[0x0EEE, 0x0000]), 14);
        assert_eq!(variable_fade_in_passes(&[0x0EEE, 0x0000]), 15);
        // Black: one pass each way.
        assert_eq!(variable_fade_out_passes(&[0; 4]), 1);
        assert_eq!(variable_fade_in_passes(&[0; 4]), 1);
        // With $ED52 = 1, two frames a pass; fade-in adds the display frame.
        assert_eq!(variable_fade_out_frames(&[0x0246], 1), 12);
        assert_eq!(variable_fade_in_frames(&[0x0246], 1), 1 + 7 * 2);
    }

    #[test]
    fn the_zio_ramp_reads_three_interleaved_series() {
        let table: Vec<u16> = (0..21).collect();
        let writes = palette_ramp_writes(&table, 7).unwrap();
        assert_eq!(writes[0], [0, 7, 14]);
        assert_eq!(writes[6], [6, 13, 20]);
        assert_eq!(palette_ramp_writes(&table[..20], 7), None);
    }

    #[test]
    fn the_tone_phase_is_every_fourth_frame() {
        assert!(tone_phase(0));
        assert!(!tone_phase(1));
        assert!(tone_phase(0xFFFC));
        assert_eq!(dbf_frames(7), 8);
    }

    #[test]
    fn the_counter_cycle_writes_on_every_fourth_frame_and_wraps_its_index() {
        // Made-up table of two series of three: 10, 11, 12 and 20, 21, 22.
        let table = [10, 11, 12, 20, 21, 22];
        let mut index = 0;
        assert_eq!(counter_cycle_step(1, &mut index, 3, &table), None);
        assert_eq!(index, 0, "an off-phase frame leaves the index");
        assert_eq!(counter_cycle_step(4, &mut index, 3, &table), Some([10, 20]));
        assert_eq!(counter_cycle_step(8, &mut index, 3, &table), Some([11, 21]));
        assert_eq!(
            counter_cycle_step(12, &mut index, 3, &table),
            Some([12, 22])
        );
        assert_eq!(index, 3);
        // `cmpi.b #3` / `bcs`: 3 restarts at 0 before the read.
        assert_eq!(
            counter_cycle_step(16, &mut index, 3, &table),
            Some([10, 20])
        );
        assert_eq!(index, 1);
        // Unsigned: a leftover $FF restarts too.
        let mut index = 0xFF;
        assert_eq!(counter_cycle_step(0, &mut index, 3, &table), Some([10, 20]));
        // A short table refuses and keeps the index.
        let mut index = 2;
        assert_eq!(counter_cycle_step(0, &mut index, 3, &table[..5]), None);
        assert_eq!(index, 2);
    }

    #[test]
    fn a_fade_to_the_saved_buffer_counts_from_the_live_words() {
        // $002 toward $024: two passes that change, one that does not.
        assert_eq!(variable_fade_to_passes(&[0x0002], &[0x0024]), 3);
        // Already there: the one pass that changes nothing.
        assert_eq!(variable_fade_to_passes(&[0x0024], &[0x0024]), 1);
        // From black it is the fade-in's count.
        assert_eq!(
            variable_fade_to_passes(&[0, 0], &[0x0EEE, 0]),
            variable_fade_in_passes(&[0x0EEE, 0])
        );
    }

    #[test]
    fn the_grow_in_lights_one_more_word_after_each_eighth_count() {
        // `moveq #$46, d7`: d7 runs 70..0; d0 steps after the passes whose
        // d7 is 64, 56, .., 8, 0 (passes 6, 14, .., 62, 70).
        assert_eq!(grow_in_lit(71, 0), 1);
        assert_eq!(grow_in_lit(71, 6), 1);
        assert_eq!(grow_in_lit(71, 7), 2);
        assert_eq!(grow_in_lit(71, 14), 2);
        assert_eq!(grow_in_lit(71, 15), 3);
        assert_eq!(grow_in_lit(71, 62), 8);
        assert_eq!(grow_in_lit(71, 63), 9);
        assert_eq!(grow_in_lit(71, 70), 9);
        // Made-up table of three: one lit is the last word; all lit is it all.
        let table = [1, 2, 3];
        assert_eq!(grow_in_words(&table, 1), Some(vec![3, 0, 0]));
        assert_eq!(grow_in_words(&table, 2), Some(vec![2, 3, 0]));
        assert_eq!(grow_in_words(&table, 3), Some(vec![1, 2, 3]));
        assert_eq!(grow_in_words(&table, 4), None);
    }

    #[test]
    fn refaze_flash_follows_the_object_countdown_bit_one() {
        // `$48` down to `$17` (50 passes): bit 1 clear -> white, bit 1 set -> field.
        assert_eq!(refaze_flash_white(0x48), Some(true));
        assert_eq!(refaze_flash_white(0x47), Some(false));
        assert_eq!(refaze_flash_white(0x46), Some(false));
        assert_eq!(refaze_flash_white(0x45), Some(true));
        assert_eq!(refaze_flash_white(0x44), Some(true));
        assert_eq!(refaze_flash_white(0x18), Some(true));
        assert_eq!(refaze_flash_white(0x17), Some(false));
        // Outside `($16, $48]`: untouched.
        assert_eq!(refaze_flash_white(0x16), None);
        assert_eq!(refaze_flash_white(0x00), None);
        assert_eq!(refaze_flash_white(0x49), None);
        assert_eq!(refaze_flash_white(0x0FFF), None);
    }

    #[test]
    fn profound_darkness_flash_matches_us_word_and_longword_arithmetic() {
        let mut words = [0x0468u16; PALETTE_WORDS];
        words[0] = 0x0EEE;
        // Pair 0: both white -> wrap and mask to 0x0110.
        words[16] = 0x0EEE;
        words[17] = 0x0EEE;
        // Pair 1: low word carries out of 16 bits into high word's bit 0.
        words[18] = 0x0001;
        words[19] = 0xFEEE;
        let baseline = words;
        let mut countdown = 16u16;
        let mut rolls = crate::battle::SliceRolls::new(&[0x0000, 0xFF7F, 0x0080]);

        // Passes 0..8: countdown runs 15 down to 8, no flash, sound, or draw.
        for expected_d6 in (8..=15).rev() {
            let step = profound_darkness_flash_step(&mut countdown, &mut words, &mut rolls);
            assert_eq!(
                step,
                ProfoundDarknessStep {
                    flashed: false,
                    play_tandle: false
                }
            );
            assert_eq!(countdown, expected_d6);
            assert_eq!(words, baseline);
            assert_eq!(rolls.drawn(), 0);
        }

        // Pass 8: countdown becomes 7 -> flashes and requests SFXID_Tandle.
        let step = profound_darkness_flash_step(&mut countdown, &mut words, &mut rolls);
        assert_eq!(
            step,
            ProfoundDarknessStep {
                flashed: true,
                play_tandle: true
            }
        );
        assert_eq!(countdown, 7);
        assert_eq!(rolls.drawn(), 0);
        // Word 0 uses unmasked 16-bit `addi.w #$222`: $0EEE + $0222 = $1110.
        assert_eq!(words[0], 0x1110);
        // Line 1 words 1..16 and lines 2..3 (words 32..64) stay untouched.
        assert_eq!(words[1..16], baseline[1..16]);
        assert_eq!(words[32..64], baseline[32..64]);
        // Line 2 longwords use `addi.l #$02220222` then `andi.l #$0EEE0EEE`:
        // `$0EEE + $0222 = $1110`, masked by `$0EEE` -> `$0000`.
        assert_eq!(words[16], 0x0000);
        assert_eq!(words[17], 0x0000);
        // 0x0001_FEEE + 0x0222_0222 = 0x0224_0110, masked by 0x0EEE_0EEE -> 0x0224, 0x0000
        // (proving 32-bit cross-word carry from low word bit 15 into high word bit 0 -> bit 1).
        assert_eq!(words[18], 0x0224);
        assert_eq!(words[19], 0x0000);
        for &w in &words[20..32] {
            assert_eq!(w, 0x068A);
        }

        // Passes 9..15: countdown 6..=1 -> flash without Tandle or RNG draw.
        for expected_d6 in (1..=6).rev() {
            let step = profound_darkness_flash_step(&mut countdown, &mut words, &mut rolls);
            assert_eq!(
                step,
                ProfoundDarknessStep {
                    flashed: true,
                    play_tandle: false
                }
            );
            assert_eq!(countdown, expected_d6);
            assert_eq!(rolls.drawn(), 0);
        }

        // Pass 15: countdown hits 0 -> flashes, draws 0x0000 -> reloads 9.
        let step = profound_darkness_flash_step(&mut countdown, &mut words, &mut rolls);
        assert_eq!(
            step,
            ProfoundDarknessStep {
                flashed: true,
                play_tandle: false
            }
        );
        assert_eq!(rolls.drawn(), 1);
        assert_eq!(countdown, 9);

        // Next burst with roll 0xFF7F -> (0xFF7F & 0x7F) + 9 = 136.
        let step = profound_darkness_flash_step(&mut countdown, &mut words, &mut rolls);
        assert!(!step.flashed && !step.play_tandle);
        assert_eq!(countdown, 8);
        for i in 0..8 {
            let step = profound_darkness_flash_step(&mut countdown, &mut words, &mut rolls);
            assert!(step.flashed);
            assert_eq!(step.play_tandle, i == 0);
        }
        assert_eq!(rolls.drawn(), 2);
        assert_eq!(countdown, 136);

        // Words outside word 0 and line 2 remained untouched across all passes.
        assert_eq!(words[1..16], baseline[1..16]);
        assert_eq!(words[32..64], baseline[32..64]);
    }
}
