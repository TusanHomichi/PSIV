//! The sound commands and the effect slots: `PlaySoundID`'s dispatch,
//! `PlayMusic`, `PlaySFX`, `PlaySpecialSFX`, `StopSFX`, `StopSpcSFX`,
//! `FadeOut`/`DoFadeOut` and `StopAllSound`
//! (`ps4.sound_driver.asm:602-1144`), and `cfF2_TrkEnd`'s hand-back of an
//! effect's channel (`:1783-1853`).
//!
//! Who holds a channel is bit 2 of each track's status byte
//! ([`TrackState::suppressed`]): a regular effect holds its music slot and
//! the special slot of its channel, a special effect holds music FM4 or
//! PSG3. Retail sets and clears those bits at fixed points, and so does this
//! module; nothing recomputes them from which tracks are playing.

use std::collections::BTreeMap;

use super::output::{
    apply_voice, do_note_off, emit_fm_global, emit_psg, emit_ym, fm_key_channel, note_off,
    psg_channel_byte, refresh_fm_volume, send_psg_volume,
};
use super::{ChipBus, Fm3Special, Role, SoundRam, TrackState, build_tracks};
use crate::sequence::{PSG_NOISE_CHANNEL, SequenceError, SoundSequence, TrackKind, psg_slot};

type Sequences = BTreeMap<u8, SoundSequence>;

/// FM3, whose effect end writes `$27 = 0` unless the music runs FM3 special
/// mode.
const FM3: u8 = 2;
/// FM4 (`$04`): the music slot `$100` a special FM effect holds, and the
/// effect channel `StopSFX`/`cfF2_TrkEnd` hand to the special slot `$340`.
const FM4: u8 = 3;
/// PSG3 (`$C0`, and noise `$E0`): the music slot `$1F0` a special PSG
/// effect holds, and the effect slot `$310` that holds the special slot
/// `$370`.
const PSG3: u8 = 2;
/// The music FM slots `$70..$130` that `PlayMusic` keys off: FM1-FM5.
const MUSIC_FM_SLOTS: u8 = 5;
/// `FadeOut`'s `$4(a6)`: fourteen volume steps, then `StopAllSound`.
const FADE_STEPS: u8 = 0x0f;
/// `SilencePSG`: the four attenuation latches at `$F`.
const PSG_SILENCE: [u8; 4] = [0x9f, 0xbf, 0xdf, 0xff];

/// What a dispatched request did, for the state the driver keeps outside
/// sound RAM.
pub(super) enum Dispatched {
    Music,
    StoppedAll,
    Other,
}

/// `PlaySoundID` (`ps4.sound_driver.asm:602-633`): music `$81-$B4`, effects
/// `$B5-$F7`, special effects `$F8-$FA`, then `$FB` fade out, `$FC` stop
/// the effects, `$FD` stop the special effects and `$FE` stop everything.
/// An id the bank lacks does nothing.
pub(super) fn dispatch(
    id: u8,
    ram: &mut SoundRam,
    sequences: &Sequences,
    bus: &mut ChipBus<'_>,
) -> Result<Dispatched, SequenceError> {
    let present = sequences.contains_key(&id);
    match id {
        0x81..=0xb4 if present => {
            play_music(ram, sequences, id, bus)?;
            return Ok(Dispatched::Music);
        }
        0xb5..=0xf7 if present => play_sfx(ram, sequences, id, bus)?,
        0xf8..=0xfa if present => play_special_sfx(ram, sequences, id, bus)?,
        0xfb => fade_out(ram, sequences, bus)?,
        0xfc => stop_sfx(ram, sequences, bus)?,
        0xfd => stop_special_sfx(ram, sequences, bus)?,
        0x00..=0x7f | 0xfe => {
            stop_all(ram, bus);
            return Ok(Dispatched::StoppedAll);
        }
        _ => {}
    }
    Ok(Dispatched::Other)
}

/// `PlayMusic` (`ps4.sound_driver.asm:635-744`): stop both kinds of effect,
/// `ClearMusicTrks` (`$27 = 0`, and the music slots, tempo, fade, FM3 mode
/// and DAC bytes cleared), set the new tracks up, then key off the music FM
/// slots `$70..$130` and silence the PSG slots `$160..$1C0` (PSG3's `$1F0`
/// is passed over) by the channel byte each slot holds, zero for an empty
/// one, and the noise channel. The `bset #2` loops between them find no
/// effect playing after `StopSFX`/`StopSpcSFX` and do nothing.
fn play_music(
    ram: &mut SoundRam,
    sequences: &Sequences,
    id: u8,
    bus: &mut ChipBus<'_>,
) -> Result<(), SequenceError> {
    let tracks = build_tracks(sequences, id, Role::Music)?;
    let tempo = sequences.get(&id).map_or(0, |sequence| sequence.tempo);
    stop_sfx(ram, sequences, bus)?;
    stop_special_sfx(ram, sequences, bus)?;
    emit_fm_global(bus, 0x27, 0);
    *bus.fm3 = Fm3Special::default();
    bus.dac.reset_session();
    ram.install_music(tracks, tempo);
    for slot in 0..MUSIC_FM_SLOTS {
        let code = music_track(&mut ram.tracks, TrackKind::Fm, slot)
            .filter(|state| !state.source.dac)
            .map_or(0, |state| fm_key_channel(state.channel));
        emit_fm_global(bus, 0x28, code);
    }
    // `$160`, the second DAC slot: retail songs leave it empty, and a DAC
    // track's channel byte `$06` ORs to the same `$1F`, a PSG data byte.
    emit_psg(bus, 0x1f);
    for slot in 0..PSG3 {
        let byte = music_track(&mut ram.tracks, TrackKind::Psg, slot)
            .map_or(0, |state| psg_channel_byte(state.channel));
        emit_psg(bus, byte | 0x1f);
    }
    emit_psg(bus, 0xff);
    Ok(())
}

/// `PlaySFX` (`ps4.sound_driver.asm:757-825`): each track holds its
/// channel's music slot and takes its effect slot, replacing whatever effect
/// was there; effects on other channels play on. An effect on tone 3
/// (`$C0`, not noise) silences tone 3 and noise first. Afterwards an effect
/// on FM4 or PSG3 holds the special slot of that channel.
fn play_sfx(
    ram: &mut SoundRam,
    sequences: &Sequences,
    id: u8,
    bus: &mut ChipBus<'_>,
) -> Result<(), SequenceError> {
    for track in build_tracks(sequences, id, Role::Sfx)? {
        let kind = track.source.kind;
        if let Some(music) = music_track(&mut ram.tracks, kind, track.slot) {
            // An FM6 effect has no retail counterpart (`BGMChnPtrs` sends
            // channel 6 to PSG1); here it holds the DAC track, whose sample
            // would drown it, so the DAC is muted as the slot is taken.
            if music.source.dac && music.active && !music.suppressed {
                note_off(music, bus);
            }
            music.suppressed = true;
        }
        if kind == TrackKind::Psg && track.channel == PSG3 {
            emit_psg(bus, 0xdf);
            emit_psg(bus, 0xff);
        }
        let slot = track.slot;
        ram.tracks.retain(|state| {
            !(state.role == Role::Sfx && state.source.kind == kind && state.slot == slot)
        });
        ram.tracks.push(track);
    }
    ram.sort();
    suppress_special(&mut ram.tracks);
    Ok(())
}

/// `PlaySpecialSFX` (`ps4.sound_driver.asm:846-909`): an FM track takes the
/// special slot `$340` and holds music FM4, a PSG track takes `$370` and
/// holds music PSG3, whatever channel each plays on. Then a regular effect
/// on FM4 or PSG3 holds the new track; for PSG3 retail also writes the last
/// track's channel byte ORed with `$1F`, and that with bit 5 flipped, to the
/// PSG.
fn play_special_sfx(
    ram: &mut SoundRam,
    sequences: &Sequences,
    id: u8,
    bus: &mut ChipBus<'_>,
) -> Result<(), SequenceError> {
    let mut channel_byte = 0;
    for track in build_tracks(sequences, id, Role::Special)? {
        let kind = track.source.kind;
        let held = match kind {
            TrackKind::Fm => FM4,
            TrackKind::Psg => PSG3,
        };
        if let Some(music) = music_track(&mut ram.tracks, kind, held) {
            music.suppressed = true;
        }
        channel_byte = match kind {
            TrackKind::Fm => fm_key_channel(track.channel),
            TrackKind::Psg => psg_channel_byte(track.channel),
        };
        ram.tracks
            .retain(|state| !(state.role == Role::Special && state.source.kind == kind));
        ram.tracks.push(track);
    }
    ram.sort();
    if suppress_special(&mut ram.tracks) {
        let silence = channel_byte | 0x1f;
        emit_psg(bus, silence);
        emit_psg(bus, silence ^ 0x20);
    }
    Ok(())
}

/// `tst.b $250(a6)` and `tst.b $310(a6)`: a playing effect on FM4 holds the
/// special FM slot and one on PSG3 the special PSG slot, playing or not.
/// Returns whether PSG3's effect is playing.
fn suppress_special(tracks: &mut [TrackState]) -> bool {
    let fm4 = sfx_playing(tracks, TrackKind::Fm, FM4);
    let psg3 = sfx_playing(tracks, TrackKind::Psg, PSG3);
    for state in tracks
        .iter_mut()
        .filter(|state| state.role == Role::Special)
    {
        state.suppressed |= match state.source.kind {
            TrackKind::Fm => fm4,
            TrackKind::Psg => psg3,
        };
    }
    psg3
}

/// `StopSFX` (`ps4.sound_driver.asm:910-964`): `$27 = 0` on port 0, leaving
/// the FM3 special-mode flag set, then every playing effect stops: its note
/// is silenced and its channel handed back. FM4 goes to a playing special
/// effect, any other FM channel to its music slot, playing or not. PSG3 and
/// noise go to the special PSG slot even when it is not playing, so the
/// music PSG3 track stays held; tones 1 and 2 go to their music slots.
fn stop_sfx(
    ram: &mut SoundRam,
    sequences: &Sequences,
    bus: &mut ChipBus<'_>,
) -> Result<(), SequenceError> {
    bus.muted = false;
    emit_fm_global(bus, 0x27, 0);
    for index in 0..ram.tracks.len() {
        let state = &mut ram.tracks[index];
        if state.role != Role::Sfx || !state.active {
            continue;
        }
        state.active = false;
        do_note_off(state, bus);
        let (kind, channel) = (state.source.kind, state.channel);
        let target = match kind {
            TrackKind::Fm if channel == FM4 && special_playing(&ram.tracks, TrackKind::Fm) => {
                special_track(&mut ram.tracks, TrackKind::Fm)
            }
            TrackKind::Fm => music_track(&mut ram.tracks, kind, channel),
            TrackKind::Psg if psg_slot(channel) == usize::from(PSG3) => {
                special_track(&mut ram.tracks, kind)
            }
            TrackKind::Psg => music_track(&mut ram.tracks, kind, psg_slot(channel) as u8),
        };
        if let Some(target) = target {
            hand_back(target, sequences, bus, true)?;
        }
    }
    ram.tracks.retain(|state| state.role != Role::Sfx);
    Ok(())
}

/// `StopSpcSFX` (`ps4.sound_driver.asm:966-998`): each playing special
/// effect stops. One that a regular effect holds just stops. Otherwise its
/// note is cut (`FMNoteOff`/`PSGNoteOff`, held or not) and music FM4 or PSG3
/// gets its channel back: the voice again, or the noise mode, when that
/// track is playing.
fn stop_special_sfx(
    ram: &mut SoundRam,
    sequences: &Sequences,
    bus: &mut ChipBus<'_>,
) -> Result<(), SequenceError> {
    bus.muted = false;
    for (kind, held) in [(TrackKind::Fm, FM4), (TrackKind::Psg, PSG3)] {
        let Some(special) = special_track(&mut ram.tracks, kind) else {
            continue;
        };
        if !special.active {
            continue;
        }
        special.active = false;
        if special.suppressed {
            continue;
        }
        note_off(special, bus);
        if let Some(music) = music_track(&mut ram.tracks, kind, held) {
            let playing = music.active;
            hand_back(music, sequences, bus, playing)?;
        }
    }
    Ok(())
}

/// `cfF2_TrkEnd` for a regular effect (`ps4.sound_driver.asm:1795-1853`),
/// after its note is cut: FM4 goes to a playing special effect, any other FM
/// channel to its music slot if that track is playing; PSG3 and noise go to
/// a playing special PSG effect, anything else to its music slot, playing or
/// not. An effect ending on FM3 also writes `$27 = 0` unless the music runs
/// FM3 special mode. A special effect's own end hands nothing back: the
/// music FM4 or PSG3 track stays held until something else releases it.
pub(super) fn release(
    ram: &mut SoundRam,
    sequences: &Sequences,
    kind: TrackKind,
    channel: u8,
    bus: &mut ChipBus<'_>,
) -> Result<(), SequenceError> {
    bus.muted = false;
    match kind {
        TrackKind::Fm => {
            let target = if channel == FM4 && special_playing(&ram.tracks, kind) {
                special_track(&mut ram.tracks, kind)
            } else {
                music_track(&mut ram.tracks, kind, channel).filter(|state| state.active)
            };
            if let Some(target) = target {
                hand_back(target, sequences, bus, true)?;
            }
            if channel == FM3 && !bus.fm3.enabled {
                emit_fm_global(bus, 0x27, 0);
            }
        }
        TrackKind::Psg => {
            let slot = psg_slot(channel);
            let target = if slot == usize::from(PSG3) && special_playing(&ram.tracks, kind) {
                special_track(&mut ram.tracks, kind)
            } else {
                music_track(&mut ram.tracks, kind, slot as u8)
            };
            if let Some(target) = target {
                hand_back(target, sequences, bus, true)?;
            }
        }
    }
    Ok(())
}

/// The hand-back itself: the track is no longer held and rests until its
/// next note; with `restore`, an FM track's voice is sent again
/// (`SendFMIns`) and a track on the noise channel gets its noise mode back.
/// Nothing is keyed on. A DAC track only stops being held.
fn hand_back(
    state: &mut TrackState,
    sequences: &Sequences,
    bus: &mut ChipBus<'_>,
    restore: bool,
) -> Result<(), SequenceError> {
    state.suppressed = false;
    if state.source.dac {
        return Ok(());
    }
    state.rest = true;
    if !restore {
        return Ok(());
    }
    match state.source.kind {
        TrackKind::Fm => {
            let Some(index) = state.fm_voice else {
                return Ok(());
            };
            let sequence =
                sequences
                    .get(&state.sequence_id)
                    .ok_or(SequenceError::MissingSequence {
                        id: state.sequence_id,
                    })?;
            apply_voice(sequence, state, index, bus)
        }
        TrackKind::Psg => {
            if state.channel == PSG_NOISE_CHANNEL {
                emit_psg(bus, state.noise);
            }
            Ok(())
        }
    }
}

/// `FadeOut` (`ps4.sound_driver.asm:1000-1006`): stop both kinds of effect,
/// start the fade (`$6(a6) = 1`, `$4(a6) = $F`) and stop the DAC track
/// (`clr.b $40(a6)`); the Z80 finishes the sample it is playing.
fn fade_out(
    ram: &mut SoundRam,
    sequences: &Sequences,
    bus: &mut ChipBus<'_>,
) -> Result<(), SequenceError> {
    stop_sfx(ram, sequences, bus)?;
    stop_special_sfx(ram, sequences, bus)?;
    ram.fade_delay = 1;
    ram.fade_steps = FADE_STEPS;
    if let Some(dac) = ram
        .tracks
        .iter_mut()
        .find(|state| state.role == Role::Music && state.source.dac)
    {
        dac.active = false;
    }
    Ok(())
}

/// `DoFadeOut` (`ps4.sound_driver.asm:1007-1049`), every frame before the
/// request is read: every other frame one step. The last step is
/// `StopAllSound`, and this returns `true`. Each other step raises the
/// volume of every playing music FM track (`$70..$130`) and of music PSG1
/// and PSG2: the PSG loop starts where the FM loop stopped, at `$160`, so
/// it covers the empty second DAC slot and never reaches PSG3 (`$1F0`). An
/// FM volume that turns negative, or a PSG volume that reaches `$10`, stops
/// its track where it is; any other is written (`RefreshFMVol`,
/// `SendPSGVol`).
pub(super) fn do_fade_out(ram: &mut SoundRam, bus: &mut ChipBus<'_>) -> bool {
    if ram.fade_steps == 0 {
        return false;
    }
    if ram.fade_delay != 0 {
        ram.fade_delay -= 1;
        return false;
    }
    ram.fade_steps -= 1;
    if ram.fade_steps == 0 {
        stop_all(ram, bus);
        return true;
    }
    ram.fade_delay = 1;
    let music = |state: &&mut TrackState| state.role == Role::Music && state.active;
    for state in ram.tracks.iter_mut().filter(music) {
        if state.source.kind != TrackKind::Fm || state.source.dac {
            continue;
        }
        bus.muted = state.suppressed;
        state.volume = state.volume.wrapping_add(1);
        if state.volume < 0 {
            state.active = false;
        } else {
            refresh_fm_volume(state, bus);
        }
    }
    for state in ram.tracks.iter_mut().filter(music) {
        if state.source.kind != TrackKind::Psg || state.slot >= PSG3 {
            continue;
        }
        bus.muted = state.suppressed;
        let volume = (state.volume as u8).wrapping_add(1);
        state.volume = volume as i8;
        if volume >= 0x10 {
            state.active = false;
        } else {
            send_psg_volume(state, bus, volume);
        }
    }
    bus.muted = false;
    false
}

/// `StopAllSound` (`ps4.sound_driver.asm:1116-1127`): `$2B = $80` and
/// `$27 = 0` on port 0, sound RAM cleared up to `$35F`, which keeps the
/// special PSG slot `$370`; then every FM channel keyed off and every
/// operator's total level set to `$7F` on both ports (`loc_D0B8A`), and
/// `SilencePSG`. The Z80 is not told: a DAC sample plays to its end.
pub(super) fn stop_all(ram: &mut SoundRam, bus: &mut ChipBus<'_>) {
    bus.muted = false;
    emit_fm_global(bus, 0x2b, 0x80);
    emit_fm_global(bus, 0x27, 0);
    ram.tracks
        .retain(|state| state.role == Role::Special && state.source.kind == TrackKind::Psg);
    ram.tempo = 0;
    ram.tempo_counter = 0;
    ram.fade_steps = 0;
    ram.fade_delay = 0;
    *bus.fm3 = Fm3Special::default();
    bus.dac.reset_session();
    for channel in [2, 1, 0] {
        emit_fm_global(bus, 0x28, channel);
        emit_fm_global(bus, 0x28, channel + 4);
    }
    for operator in 0..3 {
        for slot in 0..4 {
            let register = 0x40 + operator + 4 * slot;
            emit_ym(bus, 0, register, 0x7f);
            emit_ym(bus, 1, register, 0x7f);
        }
    }
    for value in PSG_SILENCE {
        emit_psg(bus, value);
    }
}

/// `BGMChnPtrs`: the music track set up in `slot` of `kind`.
fn music_track(tracks: &mut [TrackState], kind: TrackKind, slot: u8) -> Option<&mut TrackState> {
    tracks
        .iter_mut()
        .find(|state| state.role == Role::Music && state.source.kind == kind && state.slot == slot)
}

fn special_track(tracks: &mut [TrackState], kind: TrackKind) -> Option<&mut TrackState> {
    tracks
        .iter_mut()
        .find(|state| state.role == Role::Special && state.source.kind == kind)
}

fn special_playing(tracks: &[TrackState], kind: TrackKind) -> bool {
    tracks
        .iter()
        .any(|state| state.role == Role::Special && state.source.kind == kind && state.active)
}

fn sfx_playing(tracks: &[TrackState], kind: TrackKind, slot: u8) -> bool {
    tracks.iter().any(|state| {
        state.role == Role::Sfx && state.source.kind == kind && state.slot == slot && state.active
    })
}
