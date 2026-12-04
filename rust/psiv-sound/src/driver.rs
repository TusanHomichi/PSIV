//! PSIV's modified-SMPS track scheduler and command interpreter.
//!
//! The extraction lane feeds this module raw track bytes plus the local
//! voice/envelope tables. No JSON, ROM offsets, or psiv_tools types belong in
//! the runtime crate. The command lengths and meanings below follow
//! `reference/ps4disasm/sound/DefCFlag.txt`; unsupported future data fails
//! into a recorded error instead of silently changing the write stream.

use std::collections::BTreeMap;

use crate::dac::DacPlayer;
use crate::sequence::{
    FM_CHANNELS, PSG_CHANNELS, SequenceError, SoundBank, SoundSequence, SoundTrack, TrackKind,
    psg_slot,
};
use crate::{RegisterLog, Sn76489, Ym2612};

#[path = "commands.rs"]
mod commands;
#[path = "driver_output.rs"]
mod output;

use output::{
    apply_voice, emit_fm_frequency, emit_psg, emit_psg_frequency, emit_psg_volume, fm_frequency,
    fm_written_frequency, key_on, note_off, psg_frequency,
};

const CALL_STACK: usize = 4;
const COMMAND_BUDGET: usize = 128;
const SAMPLES_PER_TICK: usize = crate::SAMPLE_RATE as usize / crate::DRIVER_TICK_HZ as usize;

struct TrackState {
    source: SoundTrack,
    sequence_id: u8,
    is_sfx: bool,
    suppressed: bool,
    channel: u8,
    cursor: usize,
    delay: u16,
    /// `$F(a5)`'s source: the last duration byte, reused by a note that has
    /// none of its own (`FinishTrkUpdate` reloads `$E` from `$F`).
    last_length: u8,
    note_stop: u8,
    hold: bool,
    active: bool,
    /// `$10(a5)`: block+F-number from `GetFMFreq` (detune excluded) or the
    /// PSG period; zero while the track rests.
    frequency: u16,
    /// `$10(a5)` on a DAC track: the last note byte.
    dac_note: u8,
    /// Bit 1 of `(a5)` on a DAC track: the last note was a rest.
    dac_at_rest: bool,
    transpose: i8,
    detune: i8,
    volume_delta: i8,
    /// `$27(a5)`: the FM `$B4` byte, L/R pan bits with AMS/FMS.
    pan: u8,
    psg_volume: i8,
    psg_envelope: Option<usize>,
    envelope_cursor: usize,
    /// `$25(a5)` on a PSG track: the noise-control byte `cfF3_PSGNoise` wrote.
    noise: u8,
    /// `$25(a5)` on an FM track: the voice's algorithm/feedback byte, which
    /// picks the carriers volume changes move.
    fm_algorithm: u8,
    /// `$B(a5)`: the voice last selected, re-sent when an SFX hands the
    /// channel back.
    fm_voice: Option<usize>,
    fm_levels: [u8; 4],
    communication: u8,
    loop_counters: [u8; 8],
    call_stack: [usize; CALL_STACK],
    call_depth: usize,
    modulation: Option<Modulation>,
    initialized: bool,
    modulation_type: u8,
}

#[derive(Clone, Copy)]
struct Modulation {
    wait: u8,
    step_wait: u8,
    step: i8,
    steps: u8,
    offset: i16,
}

impl TrackState {
    fn new(source: SoundTrack, channel: u8, sequence_id: u8, is_sfx: bool) -> Self {
        let initial_volume = source.initial_volume;
        let psg_envelope = source.psg_envelope;
        let start_offset = source.start_offset;
        Self {
            sequence_id,
            is_sfx,
            suppressed: false,
            transpose: source.initial_transpose,
            pan: source.initial_pan,
            source,
            channel,
            cursor: start_offset,
            delay: 0,
            last_length: 1,
            note_stop: 0,
            hold: false,
            active: true,
            frequency: 0,
            dac_note: 0x80,
            dac_at_rest: false,
            detune: 0,
            volume_delta: initial_volume,
            psg_volume: initial_volume,
            psg_envelope,
            envelope_cursor: 0,
            noise: 0,
            fm_algorithm: 0,
            fm_voice: None,
            fm_levels: [0x10; 4],
            communication: 0,
            loop_counters: [0; 8],
            call_stack: [0; CALL_STACK],
            call_depth: 0,
            modulation: None,
            initialized: false,
            modulation_type: 0,
        }
    }
}

/// `cfFE_SpcFM3Mode` state in sound RAM: the special-mode flag `$F(a6)` and
/// the four operator offsets for music (`$10(a6)`) and SFX (`$18(a6)`).
#[derive(Clone, Copy, Default)]
struct Fm3Special {
    enabled: bool,
    music: [u16; 4],
    sfx: [u16; 4],
}

struct TickContext {
    tempo: u8,
    pending_sound: Option<u8>,
    error: Option<SequenceError>,
}

impl TickContext {
    fn queue_sound(&mut self, id: u8) {
        if self
            .pending_sound
            .is_none_or(|old| sound_priority(id) >= sound_priority(old))
        {
            self.pending_sound = Some(id);
        }
    }
}

struct ChipBus<'a> {
    tick: u64,
    ym: &'a mut Ym2612,
    psg: &'a mut Sn76489,
    log: &'a mut RegisterLog,
    dac: &'a mut DacPlayer,
    fm3: &'a mut Fm3Special,
}

/// The stateful scheduler in front of the two chip cores.
pub(crate) struct Driver {
    sequences: BTreeMap<u8, SoundSequence>,
    music_id: Option<u8>,
    tracks: Vec<TrackState>,
    pending_sound: Option<u8>,
    started: bool,
    pub(crate) samples_until_tick: usize,
    tick_count: u64,
    tempo: u8,
    last_error: Option<SequenceError>,
    dac: DacPlayer,
    fm3: Fm3Special,
}

impl Driver {
    pub(crate) fn new() -> Self {
        Self {
            sequences: BTreeMap::new(),
            music_id: None,
            tracks: Vec::new(),
            pending_sound: None,
            started: false,
            samples_until_tick: 0,
            tick_count: 0,
            tempo: 1,
            last_error: None,
            dac: DacPlayer::new(),
            fm3: Fm3Special::default(),
        }
    }

    pub(crate) fn load(&mut self, sequence: SoundSequence) {
        self.last_error = sequence.validate().err();
        self.tempo = sequence.tempo.max(1);
        self.sequences.clear();
        self.music_id = Some(sequence.id);
        self.sequences.insert(sequence.id, sequence);
        self.reset_playback();
        self.dac.load_samples(std::iter::empty());
    }

    pub(crate) fn load_bank(&mut self, bank: SoundBank) {
        self.sequences.clear();
        self.music_id = None;
        self.last_error = None;
        for sequence in bank.sequences {
            if self.last_error.is_none() {
                self.last_error = sequence.validate().err();
            }
            self.sequences.insert(sequence.id, sequence);
        }
        self.reset_playback();
        self.dac.load_samples(
            bank.dac_samples
                .into_iter()
                .map(|sample| (sample.id, sample.bytes)),
        );
    }

    pub(crate) fn start(&mut self) {
        let Some(id) = self.music_id else {
            self.started = false;
            return;
        };
        self.install_music(id);
        self.samples_until_tick = 0;
    }

    /// One byte into the request queue. `DoSoundQueue`
    /// (`ps4.sound_driver.asm:577-599`) subtracts `$81` from each slot and
    /// skips it on a borrow, so an id of `$80` or below is never latched: a
    /// zero `Saved_Sound_Index` copied to `Sound_Index` leaves the music
    /// playing.
    pub(crate) fn queue_sound(&mut self, id: u8) {
        if id < 0x81 {
            return;
        }
        if self
            .pending_sound
            .is_none_or(|old| sound_priority(id) >= sound_priority(old))
        {
            self.pending_sound = Some(id);
        }
    }

    pub(crate) fn tick(&mut self, ym: &mut Ym2612, psg: &mut Sn76489, log: &mut RegisterLog) {
        self.samples_until_tick = SAMPLES_PER_TICK;
        if let Some(id) = self.pending_sound.take() {
            self.dispatch(id, ym, psg, log);
            // Only a dispatch changes which channels an SFX holds between
            // the previous tick's end and this one's tracks.
            self.update_suppression(ym, psg, log);
        }
        if !self.started {
            return;
        }
        let mut context = TickContext {
            tempo: self.tempo,
            pending_sound: None,
            error: None,
        };
        let sequences = &self.sequences;
        let mut bus = ChipBus {
            tick: self.tick_count,
            ym,
            psg,
            log,
            dac: &mut self.dac,
            fm3: &mut self.fm3,
        };
        for state in &mut self.tracks {
            if !state.active || state.suppressed {
                continue;
            }
            let Some(sequence) = sequences.get(&state.sequence_id) else {
                context.error = Some(SequenceError::MissingSequence {
                    id: state.sequence_id,
                });
                state.active = false;
                continue;
            };
            tick_track(sequence, state, &mut context, &mut bus);
        }
        self.tracks.retain(|state| !state.is_sfx || state.active);
        self.tempo = context.tempo.max(1);
        if let Some(id) = context.pending_sound {
            self.queue_sound(id);
        }
        if context.error.is_some() {
            self.last_error = context.error;
        }
        self.started = self.tracks.iter().any(|state| state.active);
        self.update_suppression(ym, psg, log);
        self.tick_count = self.tick_count.saturating_add(1);
    }

    pub(crate) fn render_dac(&mut self, ym: &mut Ym2612, log: &mut RegisterLog) {
        self.dac.render(ym, log, self.tick_count);
    }

    pub(crate) fn tick_count(&self) -> u64 {
        self.tick_count
    }

    pub(crate) fn last_error(&self) -> Option<&SequenceError> {
        self.last_error.as_ref()
    }

    fn dispatch(&mut self, id: u8, ym: &mut Ym2612, psg: &mut Sn76489, log: &mut RegisterLog) {
        match id {
            0x00..=0x7f | 0xfe => self.stop_all(ym, psg, log),
            0x80 => {}
            0x81..=0xb4 if self.sequences.contains_key(&id) => {
                self.stop_all(ym, psg, log);
                self.install_music(id);
            }
            0xb5..=0xfa if self.sequences.contains_key(&id) => {
                self.start_sfx(id, ym, psg, log);
            }
            0xfb => {
                for state in &mut self.tracks {
                    state.volume_delta = state.volume_delta.saturating_add(1);
                }
            }
            0xfc | 0xfd => self.stop_sfx(ym, psg, log),
            0xff => {}
            0x81..=0xfa => {}
        }
    }

    /// `StopAllSound` also clears sound RAM, the DAC mode and FM3 special
    /// mode with it.
    fn stop_all(&mut self, ym: &mut Ym2612, psg: &mut Sn76489, log: &mut RegisterLog) {
        let mut bus = ChipBus {
            tick: self.tick_count,
            ym,
            psg,
            log,
            dac: &mut self.dac,
            fm3: &mut self.fm3,
        };
        for state in &self.tracks {
            if state.active {
                note_off(state, &mut bus);
            }
        }
        self.tracks.clear();
        self.dac.stop();
        self.dac.reset_session();
        self.fm3 = Fm3Special::default();
        self.music_id = None;
        self.started = false;
    }

    fn reset_playback(&mut self) {
        self.tracks.clear();
        self.started = false;
        self.pending_sound = None;
        self.samples_until_tick = 0;
        self.tick_count = 0;
    }

    /// `PlayMusic`. The sample clock is left alone: a dispatch runs inside a
    /// tick that has already scheduled the next one.
    fn install_music(&mut self, id: u8) {
        let tracks = match self.build_tracks(id, false) {
            Ok(tracks) => tracks,
            Err(error) => {
                self.last_error = Some(error);
                self.started = false;
                return;
            }
        };
        let Some(sequence) = self.sequences.get(&id) else {
            return;
        };
        self.music_id = Some(id);
        self.tempo = sequence.tempo.max(1);
        self.tracks = tracks;
        // `ClearMusicTrks` clears the DAC mode, the saved DAC sound and the
        // FM3 special-mode flag with the rest of sound RAM.
        self.dac.reset_session();
        self.fm3 = Fm3Special::default();
        self.tick_count = 0;
        self.started = true;
    }

    fn start_sfx(&mut self, id: u8, ym: &mut Ym2612, psg: &mut Sn76489, log: &mut RegisterLog) {
        let tracks = match self.build_tracks(id, true) {
            Ok(tracks) => tracks,
            Err(error) => {
                self.last_error = Some(error);
                return;
            }
        };
        self.stop_sfx(ym, psg, log);
        self.tracks.extend(tracks);
        self.started = true;
    }

    fn stop_sfx(&mut self, ym: &mut Ym2612, psg: &mut Sn76489, log: &mut RegisterLog) {
        let mut bus = ChipBus {
            tick: self.tick_count,
            ym,
            psg,
            log,
            dac: &mut self.dac,
            fm3: &mut self.fm3,
        };
        for state in &mut self.tracks {
            if state.is_sfx && state.active {
                note_off(state, &mut bus);
                state.active = false;
            }
        }
        self.tracks.retain(|state| !state.is_sfx);
        self.started = self.tracks.iter().any(|state| state.active);
    }

    fn build_tracks(&self, id: u8, is_sfx: bool) -> Result<Vec<TrackState>, SequenceError> {
        let Some(sequence) = self.sequences.get(&id) else {
            return Err(SequenceError::MissingSequence { id });
        };
        sequence.validate()?;
        let mut fm_used = [false; FM_CHANNELS];
        let mut psg_used = [false; PSG_CHANNELS];
        let mut tracks = Vec::with_capacity(sequence.tracks.len());
        for source in &sequence.tracks {
            let channel = match source.kind {
                TrackKind::Fm => {
                    let channel = source
                        .channel
                        .map(usize::from)
                        .filter(|channel| !fm_used[*channel])
                        .or_else(|| fm_used.iter().position(|occupied| !occupied));
                    channel.inspect(|channel| fm_used[*channel] = true)
                }
                // The noise channel shares tone 3's slot (`BGMChnPtrs` maps
                // `$E0` to the PSG3 track).
                TrackKind::Psg => source
                    .channel
                    .filter(|channel| !psg_used[psg_slot(*channel)])
                    .map(usize::from)
                    .or_else(|| psg_used.iter().position(|occupied| !occupied))
                    .inspect(|channel| psg_used[psg_slot(*channel as u8)] = true),
            };
            let Some(channel) = channel else {
                return Err(SequenceError::InvalidChannel {
                    kind: source.kind,
                    channel: source.channel.unwrap_or(u8::MAX),
                });
            };
            tracks.push(TrackState::new(source.clone(), channel as u8, id, is_sfx));
        }
        Ok(tracks)
    }

    fn update_suppression(&mut self, ym: &mut Ym2612, psg: &mut Sn76489, log: &mut RegisterLog) {
        let mut fm = [false; FM_CHANNELS];
        let mut psg_channels = [false; PSG_CHANNELS];
        for state in &self.tracks {
            if state.is_sfx && state.active {
                match state.source.kind {
                    TrackKind::Fm => fm[usize::from(state.channel)] = true,
                    TrackKind::Psg => psg_channels[psg_slot(state.channel)] = true,
                }
            }
        }
        let mut error = None;
        let sequences = &self.sequences;
        let mut bus = ChipBus {
            tick: self.tick_count,
            ym,
            psg,
            log,
            dac: &mut self.dac,
            fm3: &mut self.fm3,
        };
        for state in &mut self.tracks {
            if state.is_sfx {
                continue;
            }
            let suppressed = match state.source.kind {
                TrackKind::Fm => fm[usize::from(state.channel)],
                TrackKind::Psg => psg_channels[psg_slot(state.channel)],
            };
            if suppressed == state.suppressed {
                continue;
            }
            if suppressed {
                note_off(state, &mut bus);
            } else if let Some(sequence) = sequences.get(&state.sequence_id)
                && let Err(failed) = resume_track(sequence, state, &mut bus)
            {
                error = Some(failed);
            }
            state.suppressed = suppressed;
        }
        if error.is_some() {
            self.last_error = error;
        }
    }
}

fn sound_priority(id: u8) -> u8 {
    match id {
        0xfe => 0xff,
        0xfb..=0xfd => 0xf0,
        0xb5..=0xfa => 0xd0,
        0x81..=0xb4 => 0xc0,
        _ => 0x80,
    }
}

fn tick_track(
    sequence: &SoundSequence,
    state: &mut TrackState,
    context: &mut TickContext,
    bus: &mut ChipBus<'_>,
) {
    if !state.initialized {
        state.initialized = true;
        if let Some(index) = state.source.initial_voice
            && let Err(error) = apply_voice(sequence, state, usize::from(index), bus)
        {
            context.error = Some(error);
            state.active = false;
            return;
        }
    }
    if state.delay > 0 {
        state.delay -= 1;
        update_note_stop(state, bus);
        advance_psg_envelope(sequence, state, bus);
        if state.delay > 0 {
            advance_modulation(state, bus);
            return;
        }
    }

    state.hold = false;
    // `ProcessDACTrack` clears the rest bit before it reads.
    state.dac_at_rest = false;
    for _ in 0..COMMAND_BUDGET {
        let Some(&value) = state.source.bytes.get(state.cursor) else {
            state.active = false;
            return;
        };
        state.cursor += 1;
        if value >= 0xe0 {
            match commands::command(sequence, state, context, value, bus) {
                Ok(true) => continue,
                Ok(false) => return,
                Err(error) => {
                    context.error = Some(error);
                    state.active = false;
                    return;
                }
            }
        }
        if state.source.dac {
            update_dac_track(state, value, context.tempo, bus);
        } else {
            update_tone_track(state, value, context.tempo, bus);
        }
        return;
    }
    context.error = Some(SequenceError::CommandBudgetExceeded {
        cursor: state.cursor,
    });
    state.active = false;
}

/// `ProcessDACTrack` then the rest of `UpdateDACTrack`
/// (`ps4.sound_driver.asm:81-115`): a note is handed to `DoDACNote`; then,
/// unless the track rests, `DoDACNote` runs again on the stored note and the
/// saved sound is asked for again (`loc_D01A0`). A duration byte with no
/// note therefore strikes the last note again.
fn update_dac_track(state: &mut TrackState, value: u8, tempo: u8, bus: &mut ChipBus<'_>) {
    if value >= 0x80 {
        state.dac_note = value;
        state.dac_at_rest = bus.dac.note(value);
        state.delay = duration_from_stream(state, tempo);
    } else {
        state.delay = set_length(state, value, tempo);
    }
    if !state.dac_at_rest {
        state.dac_at_rest = bus.dac.note(state.dac_note);
        bus.dac.retrigger();
    }
}

/// `ProcessFMTrack`/`ProcessPSGTrack` then `SendFMFreq` + `DoFMNoteOn` or
/// `SendPSGFreq` + `DoPSGNoteOn`. Only FM keys off before every byte
/// (`loc_D01FA`); a PSG rest silences the channel (`GetPSGFreq`'s
/// `DoPSGNoteOff`). A duration byte with no note re-sounds the current one.
fn update_tone_track(state: &mut TrackState, value: u8, tempo: u8, bus: &mut ChipBus<'_>) {
    let kind = state.source.kind;
    if kind == TrackKind::Fm && !state.hold && state.frequency != 0 {
        note_off(state, bus);
    }
    if value < 0x80 {
        state.delay = set_length(state, value, tempo);
    } else {
        if value == 0x80 {
            state.frequency = 0;
            if kind == TrackKind::Psg {
                note_off(state, bus);
            }
        } else {
            state.frequency = match kind {
                TrackKind::Fm => fm_frequency(value, state.transpose),
                TrackKind::Psg => psg_frequency(value, state.transpose),
            };
        }
        state.delay = duration_from_stream(state, tempo);
    }
    if state.frequency == 0 {
        return;
    }
    match kind {
        TrackKind::Fm => {
            emit_fm_frequency(state, bus, fm_written_frequency(state, 0));
            key_on(state, bus);
        }
        TrackKind::Psg => {
            emit_psg_frequency(state, bus);
            emit_psg_volume(state, bus);
        }
    }
}

fn duration(state: &TrackState, value: u8, tempo: u8) -> u16 {
    u16::from(value.max(1))
        .saturating_mul(u16::from(state.source.tick_multiplier.max(1)))
        .saturating_mul(u16::from(tempo.max(1)))
}

/// `TickMultiplier`: a duration byte becomes the track's length.
fn set_length(state: &mut TrackState, value: u8, tempo: u8) -> u16 {
    state.last_length = value;
    duration(state, value, tempo)
}

/// The duration byte after a note, or the track's last length when the next
/// byte is not one (`subq.w #1, a4` keeps `$F(a5)`).
fn duration_from_stream(state: &mut TrackState, tempo: u8) -> u16 {
    if let Some(&value) = state.source.bytes.get(state.cursor)
        && value < 0x80
    {
        state.cursor += 1;
        return set_length(state, value, tempo);
    }
    duration(state, state.last_length, tempo)
}

/// Hands a channel back to its music track when the SFX that held it ends.
/// `StopSFX`/`cfF2_TrkEnd` (`ps4.sound_driver.asm:910-964, 1783-1853`) clear
/// the suppress bit, set the rest bit and re-send the music track's voice
/// with `SendFMIns`; a music track on the noise channel gets its noise mode
/// back. Nothing is keyed on: the track stays at rest until its next note.
fn resume_track(
    sequence: &SoundSequence,
    state: &mut TrackState,
    bus: &mut ChipBus<'_>,
) -> Result<(), SequenceError> {
    if state.source.dac {
        return Ok(());
    }
    state.frequency = 0;
    match state.source.kind {
        TrackKind::Fm => match state.fm_voice {
            Some(index) => apply_voice(sequence, state, index, bus),
            None => Ok(()),
        },
        TrackKind::Psg => {
            if state.channel == crate::sequence::PSG_NOISE_CHANNEL {
                emit_psg(bus, state.noise);
            }
            Ok(())
        }
    }
}

fn update_note_stop(state: &mut TrackState, bus: &mut ChipBus<'_>) {
    if state.note_stop > 0 {
        state.note_stop -= 1;
        if state.note_stop == 0 {
            note_off(state, bus);
        }
    }
}

fn advance_modulation(state: &mut TrackState, bus: &mut ChipBus<'_>) {
    let Some(mut modulation) = state.modulation else {
        return;
    };
    if modulation.wait > 0 {
        modulation.wait -= 1;
    } else if modulation.steps > 0 {
        if modulation.step_wait > 0 {
            modulation.step_wait -= 1;
        } else {
            modulation.offset = modulation.offset.wrapping_add(i16::from(modulation.step));
            modulation.steps -= 1;
            modulation.step_wait = 1;
            if state.source.kind == TrackKind::Fm && state.frequency != 0 {
                let frequency = fm_written_frequency(state, modulation.offset);
                emit_fm_frequency(state, bus, frequency);
            }
        }
    }
    state.modulation = Some(modulation);
}

fn advance_psg_envelope(sequence: &SoundSequence, state: &mut TrackState, bus: &mut ChipBus<'_>) {
    let Some(index) = state.psg_envelope else {
        return;
    };
    let Some(envelope) = sequence.psg_envelopes.get(index) else {
        return;
    };
    for _ in 0..8 {
        let Some(&control) = envelope.controls.get(state.envelope_cursor) else {
            return;
        };
        state.envelope_cursor += 1;
        match control {
            value if value < 0x80 => {
                state.psg_volume = state.psg_volume.saturating_add(value as i8);
                emit_psg_volume(state, bus);
                return;
            }
            0x80 => state.envelope_cursor = 0,
            0x81 => return,
            0x82 => {
                let Some(&index) = envelope.controls.get(state.envelope_cursor) else {
                    return;
                };
                state.envelope_cursor = usize::from(index);
            }
            0x83 => {
                state.psg_volume = 0x0f;
                emit_psg_volume(state, bus);
                return;
            }
            _ => return,
        }
    }
}

#[cfg(test)]
#[path = "driver_tests.rs"]
mod driver_tests;

#[cfg(test)]
#[path = "driver_retail_tests.rs"]
mod driver_retail_tests;
