//! Scene [`PresentationOp`] palette application on [`Cram`]: buffer/ROM/map
//! copies, tone/restore/flash/cycle programs, and variable/red fades.

use psiv_core::palette::{self, PALETTE_WORDS};
use psiv_core::{PaletteBuffer, PaletteHold, PaletteSource, PresentationOp};
use psiv_data::{MapRecord, ScenePalettes};

use super::{Cram, PALETTE_TABLE_BUFFER, Pass, Program, passes_frames};

impl Cram {
    pub(super) fn source_words(
        &mut self,
        source: PaletteSource,
        start: usize,
        count: usize,
        palettes: &ScenePalettes,
        map: Option<&MapRecord>,
    ) -> Option<Vec<u16>> {
        Some(match source {
            PaletteSource::Buffer(PaletteBuffer::Live) => self
                .view
                .words
                .iter()
                .chain(&self.saved)
                .skip(start)
                .take(count)
                .copied()
                .collect(),
            PaletteSource::Buffer(PaletteBuffer::Saved) => {
                self.saved.iter().skip(start).take(count).copied().collect()
            }
            PaletteSource::Rom(at) => self.rom(palettes, at, count)?.to_vec(),
            PaletteSource::Fill(value) => vec![value; count],
            PaletteSource::MapLines => map
                .and_then(|record| record.map_update_palette.as_deref())
                .filter(|words| count <= 32 && words.len() >= count)?[..count]
                .to_vec(),
        })
    }

    pub(super) fn copy(
        &mut self,
        source: PaletteSource,
        destination: PaletteBuffer,
        start: usize,
        count: usize,
        palettes: &ScenePalettes,
        map: Option<&MapRecord>,
    ) {
        let Some(values) = self.source_words(source, start, count, palettes, map) else {
            return;
        };
        match destination {
            PaletteBuffer::Live => {
                self.write_run(start, &values);
                // The buffers are adjacent in RAM. Boarding's 17-word copy
                // at word 48 also writes word 0 of Palette_Table_Buffer_2.
                for (offset, &value) in values.iter().enumerate() {
                    if let Some(slot) = (start + offset).checked_sub(PALETTE_WORDS)
                        && let Some(word) = self.saved.get_mut(slot)
                    {
                        *word = value;
                    }
                }
            }
            PaletteBuffer::Saved => {
                for (offset, value) in values.into_iter().enumerate() {
                    if let Some(word) = self.saved.get_mut(start + offset) {
                        *word = value;
                    }
                }
            }
        }
    }

    pub(super) fn presentation(
        &mut self,
        op: &PresentationOp,
        frame: u16,
        palettes: &ScenePalettes,
        map: Option<&MapRecord>,
        cycle_index: &mut u8,
    ) -> Option<u16> {
        match op {
            &PresentationOp::SetPaletteWords {
                offset,
                first,
                second,
            } => self.write_run(usize::from(offset), &[first, second]),
            // `addi.w #add, (Palette_Table_Buffer + 2*offset)`.
            &PresentationOp::AddPaletteWord { offset, add } => {
                let slot = usize::from(offset);
                if let Some(&word) = self.view.words.get(slot) {
                    self.write(slot, word.wrapping_add(add));
                }
            }
            &PresentationOp::PaletteCopy {
                source,
                destination,
                start,
                words,
            } => self.copy(
                source,
                destination,
                usize::from(start),
                usize::from(words),
                palettes,
                map,
            ),
            PresentationOp::PaletteIncreaseTone { frames, holds } => {
                let mut resolved = Vec::with_capacity(holds.len());
                for &PaletteHold {
                    source,
                    destination_ram,
                    words,
                } in holds.iter()
                {
                    let Some(offset) = destination_ram.checked_sub(PALETTE_TABLE_BUFFER) else {
                        continue;
                    };
                    if offset % 2 != 0 {
                        continue;
                    }
                    let start = (offset / 2) as usize;
                    let count = usize::from(words);
                    if let Some(found) = self.source_words(source, start, count, palettes, map) {
                        resolved.push((start, found));
                    }
                }
                self.start(
                    Program::Tone {
                        left: *frames,
                        holds: resolved,
                    },
                    frame,
                    cycle_index,
                );
            }
            &PresentationOp::PaletteRestoreTone { frames } => {
                self.start(Program::Restore { left: frames }, frame, cycle_index);
            }
            &PresentationOp::PaletteToneFlash {
                brighten,
                words,
                frames,
            } => self.start(
                Program::Flash {
                    brighten,
                    words: usize::from(words),
                    left: frames,
                },
                frame,
                cycle_index,
            ),
            // `loc_78296`: nine words a frame, then the frame's `dbf` wait.
            PresentationOp::RykrosPaletteCycle {
                source_rom_addr,
                destination_ram,
                words_per_frame,
                delays,
            } => {
                let per = usize::from(*words_per_frame);
                let start = destination_ram.checked_sub(PALETTE_TABLE_BUFFER)?;
                let table = self.rom(palettes, *source_rom_addr, per * delays.len())?;
                let mut writes = Vec::with_capacity(delays.len());
                let mut at = 0u16;
                for (index, &delay) in delays.iter().enumerate() {
                    writes.push((at, start as usize / 2, table[index * per..][..per].to_vec()));
                    at += u16::from(delay);
                }
                self.start(Program::Writes { elapsed: 0, writes }, frame, cycle_index);
            }
            // `loc_6ED4E`: three words of line `destination_ram`'s words 1-3,
            // then `frame_delay` frames, `steps` times.
            &PresentationOp::PaletteRampFromTable {
                source_rom_addr,
                destination_ram,
                steps,
                frame_delay,
            } => {
                let start = destination_ram.checked_sub(PALETTE_TABLE_BUFFER)? as usize / 2 + 1;
                let table = self.rom(palettes, source_rom_addr, usize::from(steps) + 14)?;
                let rows = palette::palette_ramp_writes(table, steps)?;
                let writes = rows
                    .into_iter()
                    .enumerate()
                    .map(|(n, row)| (n as u16 * frame_delay, start, row.to_vec()))
                    .collect();
                self.start(Program::Writes { elapsed: 0, writes }, frame, cycle_index);
            }
            // `loc_6E842`: two words a pass, then `frame_delay` frames.
            &PresentationOp::PaletteCycleFromTable {
                source_rom_addr,
                offset,
                second_skip,
                steps,
                frame_delay,
            } => {
                let Some(pairs) = palettes
                    .words(source_rom_addr)
                    .and_then(|table| palette::palette_cycle_writes(table, second_skip, steps))
                else {
                    self.record_missing(source_rom_addr);
                    return None;
                };
                let writes = pairs
                    .into_iter()
                    .enumerate()
                    .map(|(n, (first, second))| {
                        (
                            n as u16 * frame_delay,
                            usize::from(offset),
                            vec![first, second],
                        )
                    })
                    .collect();
                self.start(Program::Writes { elapsed: 0, writes }, frame, cycle_index);
            }
            // The Le Roof colour loops: `loc_70638`, then `VInt_Prepare`.
            &PresentationOp::CounterPaletteCycle { cycle, frames } => {
                let cycle = self.cycle(cycle, palettes)?;
                self.start(
                    Program::Cycle {
                        cycle,
                        left: frames,
                    },
                    frame,
                    cycle_index,
                );
            }
            // `loc_705D6`.
            &PresentationOp::PaletteGrowIn {
                source_rom_addr,
                offset,
                words,
                passes,
                cycle,
            } => {
                let table = self
                    .rom(palettes, source_rom_addr, usize::from(words))?
                    .to_vec();
                let cycle = self.cycle(cycle, palettes)?;
                self.start(
                    Program::GrowIn {
                        table,
                        start: usize::from(offset),
                        passes,
                        pass: 0,
                        cycle,
                    },
                    frame,
                    cycle_index,
                );
            }
            PresentationOp::EnableDisplay => self.enable_display_after_frame(),
            // `Pal_VariableFadeOut`/`In` (`$05B168`, `$05B1B8`).
            &PresentationOp::VariablePaletteFade { fade_in, mode } => {
                // A held map load's words are the buffer the fade-in copies.
                self.saved = self.unshown.take().unwrap_or(self.view.words);
                let every = palette::dbf_frames(mode);
                let (kind, first, count, frames) = if fade_in {
                    // `trap #0` clears the buffer, `VDP_EnableDisplay` spends
                    // one frame, then the passes.
                    self.set_live([0; PALETTE_WORDS]);
                    let count = palette::variable_fade_in_passes(&self.saved);
                    let frames = palette::variable_fade_in_frames(&self.saved, mode);
                    (Pass::VariableIn, 1, count, frames)
                } else {
                    let count = palette::variable_fade_out_passes(&self.view.words);
                    let frames = palette::variable_fade_out_frames(&self.view.words, mode);
                    (Pass::VariableOut, 0, count, frames)
                };
                if fade_in {
                    self.enable_display_after_frame();
                } else {
                    // `jmp ClearSpriteTableBuf` once the last pass's frames
                    // have passed: the frame after them is the first dark one.
                    self.display_change = Some((frames, false));
                }
                self.start(
                    Program::Passes {
                        kind,
                        elapsed: 0,
                        first,
                        every,
                        count,
                        words: PALETTE_WORDS,
                    },
                    frame,
                    cycle_index,
                );
                return Some(frames);
            }
            // `Pal_VariableFadeOut_Lines_1_2` / `Pal_VariableFadeToPal2`
            // (`$05B222`, `$05B26E`): the same passes over words 0-31.
            &PresentationOp::TwoLinePaletteFade { fade_in, mode } => {
                const WORDS: usize = 32;
                let every = palette::dbf_frames(mode);
                let (kind, count) = if fade_in {
                    let count = palette::variable_fade_to_passes(
                        &self.view.words[..WORDS],
                        &self.saved[..WORDS],
                    );
                    (Pass::VariableIn, count)
                } else {
                    self.saved[..WORDS].copy_from_slice(&self.view.words[..WORDS]);
                    (
                        Pass::VariableOut,
                        palette::variable_fade_out_passes(&self.view.words[..WORDS]),
                    )
                };
                self.start(
                    Program::Passes {
                        kind,
                        elapsed: 0,
                        first: 0,
                        every,
                        count,
                        words: WORDS,
                    },
                    frame,
                    cycle_index,
                );
                return Some(passes_frames(0, every, count));
            }
            // `Pal_VariableFadeToRed` copies the buffer first; both run eight
            // stages of `delay + 1` frames.
            &PresentationOp::FadeToRed { lines } | &PresentationOp::FadeFromRed { lines } => {
                let to_red = matches!(op, PresentationOp::FadeToRed { .. });
                if to_red {
                    self.saved = self.view.words;
                }
                self.start(
                    Program::Passes {
                        kind: if to_red { Pass::ToRed } else { Pass::FromRed },
                        elapsed: 0,
                        first: 0,
                        every: palette::dbf_frames(lines),
                        count: palette::RED_FADE_STAGES,
                        words: PALETTE_WORDS,
                    },
                    frame,
                    cycle_index,
                );
            }
            // `loc_79C8E` / `loc_79CCA`: one word, stepped on every eighth
            // frame until the step that ends the loop unstored.
            &PresentationOp::EndingStaffRollFadeOut {
                palette_offset,
                step,
            } => {
                let slot = usize::from(palette_offset / 2);
                let word = self.view.words.get(slot).copied().unwrap_or(0);
                let fade = palette::staff_roll_fade_out(word, frame, step);
                return Some(self.word_loop(slot, fade, frame, cycle_index));
            }
            &PresentationOp::EndingStaffRollFadeIn {
                palette_offset,
                step,
                target_bit,
            } => {
                let slot = usize::from(palette_offset / 2);
                let word = self.view.words.get(slot).copied().unwrap_or(0);
                let fade = palette::staff_roll_fade_in(word, frame, step, target_bit);
                return Some(self.word_loop(slot, fade, frame, cycle_index));
            }
            PresentationOp::EndingCreditsPaletteRamp { .. } => {
                return Some(self.credits_ramp(op.clone(), frame, palettes, cycle_index));
            }
            _ => {}
        }
        None
    }
}
