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
#[path = "driver_effects.rs"]
mod effects;
#[path = "driver_modulation.rs"]
mod modulation;
#[path = "driver_output.rs"]
mod output;
#[path = "driver_pan.rs"]
mod pan;

use modulation::Modulation;
use output::{
    apply_voice, do_note_off, fm_frequency, key_on, note_off, psg_frequency, psg_note_on,
    psg_volume_envelope,
};
use pan::PanAnimation;

const CALL_STACK: usize = 4;
/// `GetPSGFreq`'s rest (`move.w #$FFFF, $10(a5)`), told from a period by its
/// sign bit.
const PSG_REST: u16 = 0xffff;
const PSG_REST_BIT: u16 = 0x8000;
const COMMAND_BUDGET: usize = 128;
const SAMPLES_PER_TICK: usize = crate::SAMPLE_RATE as usize / crate::DRIVER_TICK_HZ as usize;

/// Which part of sound RAM a track lives in, and so what `$E(a6)` holds while
/// `UpdateSound` runs it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Role {
    /// `$40..$1F0`, `$E(a6) = 0`.
    Music,
    /// A regular effect (`PlaySFX`), `$220..$310`, `$E(a6) = $80`.
    Sfx,
    /// A special effect (`PlaySpecialSFX`, `$F8..$FA`): `$340` for FM and
    /// `$370` for PSG, `$E(a6) = $40`.
    Special,
}

struct TrackState {
    source: SoundTrack,
    sequence_id: u8,
    role: Role,
    /// The sound RAM slot the track was set up in: its FM channel, or its
    /// PSG slot ([`psg_slot`]), fixed even when `F3` moves a PSG track to
    /// noise. An effect's channel byte names the music slot it holds
    /// (`BGMChnPtrs`) and the effect slot it takes (`SFXChnPtrs`).
    slot: u8,
    /// Bit 2 of `(a5)`: another track holds the channel. The track runs, but
    /// its channel writes and key events are dropped. Set by `PlaySFX` and
    /// `PlaySpecialSFX`, cleared only where retail hands the channel back.
    suppressed: bool,
    channel: u8,
    cursor: usize,
    delay: u16,
    /// `$F(a5)`: the last length, a duration byte times the multiplier,
    /// reused by a note that has none of its own (`FinishTrkUpdate` reloads
    /// `$E` from it).
    length: u8,
    /// `$12(a5)`: frames left before `DoNoteStop` silences the note.
    note_stop: u8,
    /// `$13(a5)`: the `cfE8_NoteStop` length every note reloads.
    note_stop_length: u8,
    hold: bool,
    active: bool,
    /// `$10(a5)`: block+F-number from `GetFMFreq` (detune excluded) or the
    /// PSG period. A rest is `0` on FM and [`PSG_REST`] on PSG, where `0` is
    /// a period like any other (`SendFMFreq`'s `bne`, `SendPSGFreq`'s `bpl`).
    frequency: u16,
    /// `$10(a5)` on a DAC track: the last note byte.
    dac_note: u8,
    /// Bit 1 of `(a5)`: the track rests (a rest note, a spent note stop, or an
    /// envelope's OFF) and sends no frequency, PSG volume or DAC strike.
    rest: bool,
    transpose: i8,
    /// `$1E(a5)`: added to every written FM frequency or PSG period.
    detune: i8,
    /// `$9(a5)`: the track volume, one byte for FM and PSG alike. FM adds it
    /// to the carriers' total levels; PSG sends it as attenuation.
    volume: i8,
    /// `$27(a5)`: the FM `$B4` byte, L/R pan bits with AMS/FMS.
    pan: u8,
    psg_envelope: Option<usize>,
    /// `$C(a5)`: the volume envelope's read index, restarted by every note.
    envelope_cursor: u8,
    /// `$25(a5)` on a PSG track: the noise-control byte `cfF3_PSGNoise` wrote.
    noise: u8,
    /// `$25(a5)` on an FM track: the voice's algorithm/feedback byte, which
    /// picks the carriers volume changes move.
    fm_algorithm: u8,
    /// `$B(a5)`: the voice last selected, re-sent when an effect hands the
    /// channel back.
    fm_voice: Option<usize>,
    fm_levels: [u8; 4],
    communication: u8,
    loop_counters: [u8; 8],
    call_stack: [usize; CALL_STACK],
    call_depth: usize,
    modulation: Modulation,
    pan_animation: PanAnimation,
    initialized: bool,
}

impl TrackState {
    fn new(source: SoundTrack, channel: u8, sequence_id: u8, role: Role) -> Self {
        let slot = match source.kind {
            TrackKind::Fm => channel,
            TrackKind::Psg => psg_slot(channel) as u8,
        };
        Self {
            sequence_id,
            role,
            slot,
            suppressed: false,
            transpose: source.initial_transpose,
            pan: source.initial_pan,
            volume: source.initial_volume,
            psg_envelope: source.psg_envelope,
            modulation: Modulation::new(source.modulation_envelope),
            cursor: source.start_offset,
            source,
            channel,
            // `PlayMusic`/`PlaySFX` start `$E` at 1: the first frame reads.
            delay: 1,
            length: 0,
            note_stop: 0,
            note_stop_length: 0,
            hold: false,
            active: true,
            frequency: 0,
            dac_note: 0x80,
            rest: false,
            detune: 0,
            envelope_cursor: 0,
            noise: 0,
            fm_algorithm: 0,
            fm_voice: None,
            fm_levels: [0x10; 4],
            communication: 0,
            loop_counters: [0; 8],
            call_stack: [0; CALL_STACK],
            call_depth: 0,
            pan_animation: PanAnimation::default(),
            initialized: false,
        }
    }

    /// `UpdateSound`'s order: music in descriptor order, then the effect
    /// slots (FM before PSG, by channel), then the special FM and PSG slots.
    fn update_order(&self) -> (u8, bool, u8) {
        match self.role {
            Role::Music => (0, false, 0),
            Role::Sfx => (1, self.source.kind == TrackKind::Psg, self.slot),
            Role::Special => (2, self.source.kind == TrackKind::Psg, 0),
        }
    }
}

/// `cfFE_SpcFM3Mode` state in sound RAM: the special-mode flag `$F(a6)` and
/// the four operator offsets for music (`$10(a6)`) and effects (`$18(a6)`).
#[derive(Clone, Copy, Default)]
struct Fm3Special {
    enabled: bool,
    music: [u16; 4],
    sfx: [u16; 4],
}

/// The rest of sound RAM (`$FF5000`): the tracks and the driver-wide bytes
/// the effects and the tempo keep.
#[derive(Default)]
struct SoundRam {
    /// Every track set up, in [`TrackState::update_order`]. Music tracks and
    /// the special slots stay after they end, as their RAM does; a finished
    /// regular effect is dropped, since nothing reads its slot again.
    tracks: Vec<TrackState>,
    /// `$2(a6)`: see [`SoundSequence::tempo`].
    tempo: u8,
    /// `$1(a6)`: frames until `DoTempo` next delays the music.
    tempo_counter: u8,
    /// `$4(a6)`: `DoFadeOut` steps left.
    fade_steps: u8,
    /// `$6(a6)`: frames until the next fade step.
    fade_delay: u8,
}

impl SoundRam {
    /// `PlayMusic`'s track setup after `ClearMusicTrks`: the new tracks
    /// replace the music slots, and the tempo and fade bytes start over.
    fn install_music(&mut self, tracks: Vec<TrackState>, tempo: u8) {
        self.tracks.retain(|state| state.role != Role::Music);
        let effects = std::mem::replace(&mut self.tracks, tracks);
        self.tracks.extend(effects);
        self.tempo = tempo;
        self.tempo_counter = tempo;
        self.fade_steps = 0;
        self.fade_delay = 0;
    }

    fn sort(&mut self) {
        self.tracks.sort_by_key(TrackState::update_order);
    }

    /// `DoTempo` (`ps4.sound_driver.asm:1050-1066`): a nonzero tempo counts
    /// `$1(a6)` down every frame; when it runs out it reloads, and every
    /// playing music track waits one frame more. Effects are not slowed.
    fn do_tempo(&mut self) {
        if self.tempo == 0 {
            return;
        }
        self.tempo_counter = self.tempo_counter.wrapping_sub(1);
        if self.tempo_counter != 0 {
            return;
        }
        self.tempo_counter = self.tempo;
        for state in &mut self.tracks {
            if state.active && state.role == Role::Music {
                state.delay += 1;
            }
        }
    }
}

struct TickContext {
    /// A tempo `cfEA_SetTempo` set this frame.
    tempo: Option<u8>,
    pending_sound: Option<u8>,
    error: Option<SequenceError>,
    /// A regular effect track's `cfF2_TrkEnd`: its kind and channel, whose
    /// owner gets the channel back before the next track runs.
    release: Option<(TrackKind, u8)>,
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
    /// The track being updated is suppressed (bit 2 of `(a5)`): it runs, but
    /// its channel writes and key events are dropped.
    muted: bool,
}

/// The stateful scheduler in front of the two chip cores.
pub(crate) struct Driver {
    sequences: BTreeMap<u8, SoundSequence>,
    music_id: Option<u8>,
    ram: SoundRam,
    pending_sound: Option<u8>,
    pub(crate) samples_until_tick: usize,
    tick_count: u64,
    last_error: Option<SequenceError>,
    dac: DacPlayer,
    fm3: Fm3Special,
}

impl Driver {
    pub(crate) fn new() -> Self {
        Self {
            sequences: BTreeMap::new(),
            music_id: None,
            ram: SoundRam::default(),
            pending_sound: None,
            samples_until_tick: 0,
            tick_count: 0,
            last_error: None,
            dac: DacPlayer::new(),
            fm3: Fm3Special::default(),
        }
    }

    pub(crate) fn load(&mut self, sequence: SoundSequence) {
        self.last_error = sequence.validate().err();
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

    /// Sets the loaded sequence's tracks up as music, writing nothing: the
    /// fixture seam behind [`crate::SoundMachine::start`]. A queued music id
    /// goes through `PlayMusic` instead.
    pub(crate) fn start(&mut self) {
        let Some(id) = self.music_id else {
            return;
        };
        match build_tracks(&self.sequences, id, Role::Music) {
            Ok(tracks) => {
                let tempo = self.sequences.get(&id).map_or(0, |sequence| sequence.tempo);
                self.ram.tracks.clear();
                self.ram.install_music(tracks, tempo);
                self.dac.reset_session();
                self.fm3 = Fm3Special::default();
                self.tick_count = 0;
            }
            Err(error) => self.last_error = Some(error),
        }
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

    /// `UpdateSound` (`ps4.sound_driver.asm:1-71`): `DoTempo`, `DoFadeOut`,
    /// the request, then every playing track in sound RAM order, music,
    /// effects and special effects. `DoFadeIn` runs first in retail, but
    /// nothing sets its flag `$28(a6)`, so it never acts.
    pub(crate) fn tick(&mut self, ym: &mut Ym2612, psg: &mut Sn76489, log: &mut RegisterLog) {
        self.samples_until_tick = SAMPLES_PER_TICK;
        let Self {
            sequences,
            music_id,
            ram,
            pending_sound,
            tick_count,
            dac,
            fm3,
            ..
        } = self;
        let mut bus = ChipBus {
            tick: *tick_count,
            ym,
            psg,
            log,
            dac,
            fm3,
            muted: false,
        };
        let mut context = TickContext {
            tempo: None,
            pending_sound: None,
            error: None,
            release: None,
        };
        ram.do_tempo();
        // `StopAllSound` at the fade's end also clears the request bytes
        // `DoSoundQueue` has not read yet.
        if effects::do_fade_out(ram, &mut bus) {
            *pending_sound = None;
            *music_id = None;
        }
        if let Some(id) = pending_sound.take() {
            bus.muted = false;
            match effects::dispatch(id, ram, sequences, &mut bus) {
                Ok(effects::Dispatched::Music) => {
                    *music_id = Some(id);
                    *tick_count = 0;
                    bus.tick = 0;
                }
                Ok(effects::Dispatched::StoppedAll) => *music_id = None,
                Ok(effects::Dispatched::Other) => {}
                Err(error) => context.error = Some(error),
            }
        }
        for index in 0..ram.tracks.len() {
            let state = &mut ram.tracks[index];
            if !state.active {
                continue;
            }
            bus.muted = state.suppressed;
            match sequences.get(&state.sequence_id) {
                Some(sequence) => tick_track(sequence, state, &mut context, &mut bus),
                None => {
                    context.error = Some(SequenceError::MissingSequence {
                        id: state.sequence_id,
                    });
                    state.active = false;
                }
            }
            if !state.active && state.role == Role::Sfx && context.release.is_none() {
                state.hold = false;
                note_off(state, &mut bus);
                context.release = Some((state.source.kind, state.channel));
            }
            if let Some((kind, channel)) = context.release.take()
                && let Err(error) = effects::release(ram, sequences, kind, channel, &mut bus)
            {
                context.error.get_or_insert(error);
            }
        }
        ram.tracks
            .retain(|state| state.role != Role::Sfx || state.active);
        if let Some(tempo) = context.tempo {
            ram.tempo = tempo;
            ram.tempo_counter = tempo;
        }
        if let Some(id) = context.pending_sound {
            self.queue_sound(id);
        }
        if context.error.is_some() {
            self.last_error = context.error;
        }
        self.tick_count = self.tick_count.saturating_add(1);
    }

    /// Executes retail `StopAllSound` (`0xFE`) immediately, clearing any queued
    /// sound request and silencing active chip channels.
    pub(crate) fn stop_all(&mut self, ym: &mut Ym2612, psg: &mut Sn76489, log: &mut RegisterLog) {
        self.pending_sound = None;
        self.music_id = None;
        let mut bus = ChipBus {
            tick: self.tick_count,
            ym,
            psg,
            log,
            dac: &mut self.dac,
            fm3: &mut self.fm3,
            muted: false,
        };
        effects::stop_all(&mut self.ram, &mut bus);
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

    fn reset_playback(&mut self) {
        self.ram = SoundRam::default();
        self.fm3 = Fm3Special::default();
        self.pending_sound = None;
        self.samples_until_tick = 0;
        self.tick_count = 0;
    }
}

/// A sound's tracks, set up as `role`, each on its descriptor's channel or
/// the first free one of its family.
fn build_tracks(
    sequences: &BTreeMap<u8, SoundSequence>,
    id: u8,
    role: Role,
) -> Result<Vec<TrackState>, SequenceError> {
    let Some(sequence) = sequences.get(&id) else {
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
        tracks.push(TrackState::new(source.clone(), channel as u8, id, role));
    }
    Ok(tracks)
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
    }
    let result = if state.delay > 0 {
        between_notes(sequence, state, bus)
    } else {
        read_note(sequence, state, context, bus)
    };
    if let Err(error) = result {
        context.error = Some(error);
        state.active = false;
    }
}

/// Between notes (`loc_D01D2`, `loc_D0E10`, `loc_D00F0`): `DoNoteStop`, and
/// unless it just ran out (or the track is the DAC's), `DoPanAnim` on FM or
/// `DoVolumeEnv` on PSG, then `DoModulation` and the frequency refresh.
fn between_notes(
    sequence: &SoundSequence,
    state: &mut TrackState,
    bus: &mut ChipBus<'_>,
) -> Result<(), SequenceError> {
    if update_note_stop(state, bus) || state.source.dac {
        return Ok(());
    }
    match state.source.kind {
        TrackKind::Fm => pan::update(state, bus)?,
        TrackKind::Psg => psg_volume_envelope(sequence, state, bus),
    }
    state.modulation.advance();
    modulation::refresh_frequency(sequence, state, bus)
}

/// `ProcessFMTrack`/`ProcessPSGTrack`/`ProcessDACTrack`: commands up to the
/// next note or duration byte.
fn read_note(
    sequence: &SoundSequence,
    state: &mut TrackState,
    context: &mut TickContext,
    bus: &mut ChipBus<'_>,
) -> Result<(), SequenceError> {
    state.hold = false;
    // `ProcessDACTrack`/`ProcessPSGTrack` clear the rest bit before they read.
    state.rest = false;
    for _ in 0..COMMAND_BUDGET {
        let Some(&value) = state.source.bytes.get(state.cursor) else {
            state.active = false;
            return Ok(());
        };
        state.cursor += 1;
        if value >= 0xe0 {
            if commands::command(sequence, state, context, value, bus)? {
                continue;
            }
            return Ok(());
        }
        if state.source.dac {
            update_dac_track(state, value, bus);
            return Ok(());
        }
        return update_tone_track(sequence, state, value, bus);
    }
    Err(SequenceError::CommandBudgetExceeded {
        cursor: state.cursor,
    })
}

/// `ProcessDACTrack` then the rest of `UpdateDACTrack`
/// (`ps4.sound_driver.asm:81-115`): a note is handed to `DoDACNote`; then,
/// unless the track rests, `DoDACNote` runs again on the stored note and the
/// saved sound is asked for again (`loc_D01A0`). A duration byte with no
/// note therefore strikes the last note again.
fn update_dac_track(state: &mut TrackState, value: u8, bus: &mut ChipBus<'_>) {
    if bus.muted {
        if value >= 0x80 {
            state.dac_note = value;
            state.rest = value == 0x80;
            state.delay = duration_from_stream(state);
        } else {
            state.delay = set_length(state, value);
            state.rest = state.dac_note == 0x80;
        }
        finish_track_update(state);
        return;
    }
    if value >= 0x80 {
        state.dac_note = value;
        state.rest = bus.dac.note(value);
        state.delay = duration_from_stream(state);
    } else {
        state.delay = set_length(state, value);
    }
    finish_track_update(state);
    if !state.rest {
        state.rest = bus.dac.note(state.dac_note);
        bus.dac.retrigger();
    }
}

/// `ProcessFMTrack`/`ProcessPSGTrack` then `SendFMFreq`, `StartPanAnim` and
/// `DoFMNoteOn`, or `SendPSGFreq` and `DoPSGNoteOn`. Only FM keys off before
/// every byte (`loc_D01FA`, `DoFMNoteOff`, which skips a held note); a PSG
/// rest silences the channel (`GetPSGFreq`'s `DoPSGNoteOff`). A duration
/// byte with no note re-sounds the current one, or keeps resting after a
/// rest.
fn update_tone_track(
    sequence: &SoundSequence,
    state: &mut TrackState,
    value: u8,
    bus: &mut ChipBus<'_>,
) -> Result<(), SequenceError> {
    let kind = state.source.kind;
    if kind == TrackKind::Fm {
        do_note_off(state, bus);
    }
    if value < 0x80 {
        state.delay = set_length(state, value);
    } else {
        state.frequency = match (kind, value) {
            (TrackKind::Fm, 0x80) => 0,
            (TrackKind::Psg, 0x80) => {
                do_note_off(state, bus);
                PSG_REST
            }
            (TrackKind::Fm, note) => fm_frequency(note, state.transpose),
            (TrackKind::Psg, note) => psg_frequency(note, state.transpose),
        };
        state.delay = duration_from_stream(state);
    }
    finish_track_update(state);
    modulation::send_frequency(sequence, state, bus)?;
    match kind {
        TrackKind::Fm => {
            pan::start(state, bus)?;
            if !state.rest {
                key_on(state, bus);
            }
        }
        // DoPSGNoteOn steps the envelope even at rest; SendPSGVol then
        // writes nothing.
        TrackKind::Psg => psg_note_on(sequence, state, bus),
    }
    Ok(())
}

/// `FinishTrkUpdate` (`ps4.sound_driver.asm:230-250`): unless the note is
/// held (`cfE7_Hold`), every note or duration byte reloads the note stop,
/// restarts the volume and modulation envelopes and reloads the sweep.
fn finish_track_update(state: &mut TrackState) {
    if !state.hold {
        state.note_stop = state.note_stop_length;
        state.envelope_cursor = 0;
        state.modulation.restart();
    }
}

/// `TickMultiplier` (`ps4.sound_driver.asm:210-221`): the duration byte
/// times the track's multiplier, a byte product, becomes `$F(a5)` and the
/// frames until the next read.
fn set_length(state: &mut TrackState, value: u8) -> u16 {
    state.length = value.wrapping_mul(state.source.tick_multiplier);
    frames(state.length)
}

/// `$E(a5)` counts a length down from the next frame, so a length of zero
/// wraps and waits 256 frames.
fn frames(length: u8) -> u16 {
    match length {
        0 => 256,
        length => u16::from(length),
    }
}

/// The duration byte after a note, or the track's last length when the next
/// byte is not one (`subq.w #1, a4` keeps `$F(a5)`).
fn duration_from_stream(state: &mut TrackState) -> u16 {
    if let Some(&value) = state.source.bytes.get(state.cursor)
        && value < 0x80
    {
        state.cursor += 1;
        return set_length(state, value);
    }
    frames(state.length)
}

/// `DoNoteStop`/`DoDACNoteStop` (`ps4.sound_driver.asm:251-276`): count the
/// note stop down; when it runs out the track rests and its note is
/// silenced (`DoFMNoteOff` passes over a held FM note), and `DoNoteStop`
/// drops the rest of that frame's update (`addq.w #4, sp`). Returns whether
/// it ran out.
fn update_note_stop(state: &mut TrackState, bus: &mut ChipBus<'_>) -> bool {
    if state.note_stop == 0 {
        return false;
    }
    state.note_stop -= 1;
    if state.note_stop != 0 {
        return false;
    }
    state.rest = true;
    do_note_off(state, bus);
    true
}

#[cfg(test)]
#[path = "driver_tests.rs"]
mod driver_tests;

#[cfg(test)]
#[path = "driver_retail_tests.rs"]
mod driver_retail_tests;

#[cfg(test)]
#[path = "driver_psg_tests.rs"]
mod driver_psg_tests;

#[cfg(test)]
#[path = "driver_timing_tests.rs"]
mod driver_timing_tests;

#[cfg(test)]
#[path = "driver_modulation_tests.rs"]
mod driver_modulation_tests;

#[cfg(test)]
#[path = "driver_effects_tests.rs"]
mod driver_effects_tests;

#[cfg(test)]
#[path = "driver_pan_tests.rs"]
mod driver_pan_tests;
