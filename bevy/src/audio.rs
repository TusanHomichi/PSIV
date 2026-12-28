//! Desktop sound output. Only the window mounts this bridge. The presenter
//! supplies ordered requests and the audio device clocks the synthesizer.

mod source;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;

use bevy::audio::{AddAudioSource as _, AudioSinkPlayback, Volume};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use kit_bevy_shell::audio::{
    ExternalMusicAsset, KitAudioAssetsPlugin, PcmAudioAsset, SingleUseStreamAsset,
};
use psiv_data::{AudioSettings, PackOverlay, SoundFiles};
use psiv_frame::presenter::{AudioAction, HostAudio};
use psiv_shell::sfx::{UiChime, chime_gain_pct};
use psiv_sound::playback::{Channel, CueRouter, OutputLevels};
use psiv_sound::{SoundBank, SoundMachine};

use self::source::{BoundedMusicAsset, Change, Chip, ClipKind, External, UiChimeBank};
use crate::session_host::{HostUpdateSet, PsivSessionResource, step_session_system};

#[derive(Resource)]
pub(crate) struct Output {
    chip: Chip,
    external: External,
    router: CueRouter,
    ui_chimes: UiChimeBank,
    ui_voices: [Option<Entity>; UiChime::COUNT],
    pending_ui: VecDeque<UiChime>,
    settings: AudioSettings,
    levels: OutputLevels,
    paused: bool,
    last_tick: Option<u64>,
}

impl Output {
    fn new(
        bank: SoundBank,
        files: &SoundFiles,
        settings: AudioSettings,
    ) -> (Self, SingleUseStreamAsset) {
        let mut machine = SoundMachine::new();
        machine.load_bank(bank);
        let levels = OutputLevels::new(&settings, false);
        machine.set_mix(levels.chip);
        let (chip, chip_asset) = Chip::new(machine);
        (
            Self {
                chip,
                external: External::default(),
                router: CueRouter::new(files),
                ui_chimes: UiChimeBank::default(),
                ui_voices: [None; UiChime::COUNT],
                pending_ui: VecDeque::new(),
                settings,
                levels,
                paused: false,
                last_tick: None,
            },
            chip_asset,
        )
    }

    fn flush_chip(&mut self) {
        self.chip.flush();
    }

    fn observe(&mut self, state: &mut PsivSessionResource) {
        let tick = state.clock().steps;
        let events = state.take_pending_audio();
        if self.last_tick == Some(tick) && events.is_empty() {
            return;
        }
        self.last_tick = Some(tick);
        self.dispatch_events(&events, state.pack());
    }

    fn observe_pending(&mut self, state: &mut PsivSessionResource) {
        let events = state.take_pending_audio();
        if !events.is_empty() {
            self.dispatch_events(&events, state.pack());
        }
    }

    fn dispatch(&mut self, tick: u64, events: &[HostAudio], pack: &PackOverlay) {
        if self.last_tick == Some(tick) {
            return;
        }
        self.last_tick = Some(tick);
        self.dispatch_events(events, pack);
    }

    fn dispatch_events(&mut self, events: &[HostAudio], pack: &PackOverlay) {
        for event in events {
            match event.action(false) {
                Some(AudioAction::Play(id) | AudioAction::StartTitle(id)) => {
                    // The single chip player is already mounted at startup.
                    self.router
                        .play(id, &self.settings, pack, &mut self.chip, &mut self.external);
                }
                Some(AudioAction::PauseMusic) => self.paused = true,
                Some(AudioAction::ResumeMusic) => self.paused = false,
                None => {}
            }
        }
    }

    fn focus(&mut self, focused: bool) {
        let levels = OutputLevels::new(&self.settings, !focused && self.settings.mute_on_unfocus);
        if self.levels != levels {
            self.chip.set_mix(levels.chip);
            self.levels = levels;
        }
    }

    pub(crate) fn apply_settings(&mut self, settings: AudioSettings, focused: bool) {
        if self.settings == settings {
            return;
        }
        let switched_to_chip_only = settings.source_mode == psiv_data::AudioSourceMode::ChipOnly
            && self.settings.source_mode != psiv_data::AudioSourceMode::ChipOnly;
        self.settings = settings;
        if switched_to_chip_only {
            self.router.stop_all_external(&mut self.external);
        }
        self.focus(focused);
    }

    pub(crate) fn reload(
        &mut self,
        bank: SoundBank,
        files: &SoundFiles,
        state: &mut PsivSessionResource,
    ) {
        // Prepare the replacement SoundMachine completely off the audio
        // callback thread so reload performs an O(1) swap with zero callback
        // allocation or map teardown.
        let mut machine = SoundMachine::new();
        machine.load_bank(bank);
        machine.set_mix(self.levels.chip);
        self.chip.replace_machine(machine);
        self.external.clear_for_reload();
        self.router = CueRouter::new(files);
        self.paused = false;
        self.last_tick = None;
        let tick = state.clock().steps;
        let initial_events = state.enable_audio_queue();
        self.dispatch(tick, &initial_events, state.pack());
    }

    pub(crate) fn play_ui_chime(&mut self, chime: UiChime) {
        // Defer mute/gain evaluation until `update_players` runs after
        // `SyncSettings` and window focus updates for this frame.
        self.pending_ui.push_back(chime);
    }
}

fn sound_bank(files: &SoundFiles) -> Result<SoundBank, String> {
    SoundBank::try_from(files).map_err(|err| format!("sound bank: {err}"))
}

/// Validates and builds the pack's sound bank without opening an audio device.
pub(crate) fn build_sound_bank(files: &SoundFiles) -> Result<SoundBank, String> {
    sound_bank(files)
}

#[derive(Component, Clone, Copy)]
enum Voice {
    Chip,
    File {
        channel: Channel,
        volume_pct: u16,
        speed: f32,
    },
    Ui(UiChime),
}

/// Checks the mounted pack's sound bank without touching any audio device.
pub(crate) fn validate(app: &App) -> Result<(), String> {
    let state = app.world().resource::<PsivSessionResource>();
    let files = state.session().runtime().data().sound();
    sound_bank(files).map(|_| ())
}

fn register_output_systems(
    app: &mut App,
    output: Output,
    chip_asset: SingleUseStreamAsset,
    register_audio_sources: bool,
) {
    if register_audio_sources {
        app.add_plugins(KitAudioAssetsPlugin)
            .add_audio_source::<BoundedMusicAsset>();
    } else {
        app.init_asset::<SingleUseStreamAsset>()
            .init_asset::<PcmAudioAsset>()
            .init_asset::<ExternalMusicAsset>()
            .init_asset::<BoundedMusicAsset>();
    }
    let chip = app
        .world_mut()
        .resource_mut::<Assets<SingleUseStreamAsset>>()
        .add(chip_asset);
    app.world_mut()
        .spawn((Voice::Chip, AudioPlayer(chip), PlaybackSettings::ONCE));
    app.insert_resource(output)
        // One render can cover multiple ticks. Consume each tick before the
        // next call replaces last_effects, including during catch-up.
        .add_systems(
            FixedUpdate,
            dispatch_tick
                .after(step_session_system)
                .run_if(resource_exists::<PsivSessionResource>),
        )
        .add_systems(
            Update,
            (update_players, sync_controls)
                .chain()
                .after(HostUpdateSet::SyncSettings),
        );
}

/// Probes host audio synthesis + Bevy offline mixer initialization safely on
/// desktop or headless `--self-check` environments without opening an OS audio
/// device.
#[must_use]
pub fn probe_host_audio(audio_settings: &AudioSettings) -> (bool, String) {
    use std::sync::Arc;

    use bevy::audio::{Decodable as _, Source as _};

    let mut chimes = UiChimeBank::default();
    let mut confirm_pcm = None;
    for chime in [
        UiChime::Move,
        UiChime::Confirm,
        UiChime::Cancel,
        UiChime::FmPreview,
        UiChime::PsgPreview,
    ] {
        let pcm = match chimes.clip(chime) {
            Ok(pcm) => pcm,
            Err(err) => return (false, format!("ui chime synthesis failed: {err}")),
        };
        let samples: Vec<f32> = PcmAudioAsset::one_shot(Arc::clone(&pcm))
            .decoder()
            .take(64)
            .collect();
        if samples.is_empty() || samples.iter().any(|sample| !sample.is_finite()) {
            return (false, format!("ui chime decoder invalid ({chime:?})"));
        }
        if chime == UiChime::Confirm {
            confirm_pcm = Some(pcm);
        }
    }

    let (_chip_handle, chip_asset) = Chip::new(SoundMachine::new());
    let chip_decoder = chip_asset.decoder();
    if chip_decoder.sample_rate().get() != psiv_sound::SAMPLE_RATE
        || chip_decoder.channels().get() != 2
    {
        return (false, "chip audio decoder format mismatch".to_owned());
    }
    let chip_samples: Vec<f32> = chip_decoder.take(128).collect();
    if chip_samples.len() != 128 || chip_samples.iter().any(|sample| !sample.is_finite()) {
        return (
            false,
            "chip audio decoder produced invalid samples".to_owned(),
        );
    }

    if let Some(confirm_pcm) = confirm_pcm {
        let mixed = kit_audio::pcm::probe_offline_mix(
            PcmAudioAsset::one_shot(confirm_pcm).decoder(),
            0.5,
            64,
        );
        if mixed.is_empty() || mixed.iter().any(|sample| !sample.is_finite()) {
            return (false, "offline mixer produced invalid samples".to_owned());
        }
    }

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()));
    install_standby(&mut app, audio_settings.clone(), false);
    if let Some(mut output) = app.world_mut().get_resource_mut::<Output>() {
        output.play_ui_chime(UiChime::Confirm);
    } else {
        return (
            false,
            "standby audio Output resource missing after install".to_owned(),
        );
    }
    app.update();
    if app.world().get_resource::<Output>().is_none() {
        return (
            false,
            "audio Output resource missing after update".to_owned(),
        );
    }
    (
        true,
        format!(
            "engine=bevy_audio mix_rate={}Hz voices=chip,file,ui",
            psiv_sound::SAMPLE_RATE
        ),
    )
}

pub(crate) fn install(app: &mut App, audio_settings: AudioSettings) -> Result<(), String> {
    install_inner(app, audio_settings, true)
}

#[cfg(test)]
pub(crate) fn install_headless(app: &mut App, audio_settings: AudioSettings) -> Result<(), String> {
    install_inner(app, audio_settings, false)
}

/// Installs an idle audio [`Output`] before a session pack is loaded so the
/// launcher can later swap in the session's sound bank seamlessly.
pub(crate) fn install_standby(
    app: &mut App,
    audio_settings: AudioSettings,
    register_audio_sources: bool,
) {
    let (output, chip_asset) =
        Output::new(SoundBank::default(), &SoundFiles::default(), audio_settings);
    register_output_systems(app, output, chip_asset, register_audio_sources);
}

fn install_inner(
    app: &mut App,
    audio_settings: AudioSettings,
    register_audio_sources: bool,
) -> Result<(), String> {
    let (mut output, chip_asset, tick, initial_events, pack) = {
        let mut state = app.world_mut().resource_mut::<PsivSessionResource>();
        let files = state.session().runtime().data().sound();
        let bank = sound_bank(files)?;
        let (output, chip_asset) = Output::new(bank, files, audio_settings);
        let tick = state.clock().steps;
        let initial_events = state.enable_audio_queue();
        let pack = state.pack().clone();
        (output, chip_asset, tick, initial_events, pack)
    };
    output.dispatch(tick, &initial_events, &pack);
    register_output_systems(app, output, chip_asset, register_audio_sources);
    Ok(())
}

#[cfg(test)]
impl Output {
    pub(crate) fn active_ui_voices(&self) -> usize {
        self.ui_voices.iter().filter(|v| v.is_some()).count()
    }
}

#[cfg(test)]
pub(crate) fn installed_settings(app: &App) -> Option<&AudioSettings> {
    app.world()
        .get_resource::<Output>()
        .map(|out| &out.settings)
}

fn dispatch_tick(mut state: ResMut<PsivSessionResource>, mut output: ResMut<Output>) {
    output.observe(&mut state);
}

fn update_players(
    mut commands: Commands,
    mut state: Option<ResMut<PsivSessionResource>>,
    mut output: ResMut<Output>,
    mut music_assets: ResMut<Assets<ExternalMusicAsset>>,
    mut bounded_music_assets: ResMut<Assets<BoundedMusicAsset>>,
    mut pcm_assets: ResMut<Assets<PcmAudioAsset>>,
    window: Query<&Window, With<PrimaryWindow>>,
) {
    output.flush_chip();
    if let Some(ref mut state) = state {
        output.observe_pending(state);
    }
    if let Ok(window) = window.single() {
        output.focus(window.focused);
    }
    for channel in [Channel::Music, Channel::Effect] {
        let player = output.external.player(channel);
        let change = std::mem::take(&mut player.change);
        if matches!(change, Change::Keep) {
            continue;
        }
        if let Some(previous) = player.entity.take() {
            commands.entity(previous).despawn();
        }
        if let Change::Start(clip) = change {
            let voice = Voice::File {
                channel,
                volume_pct: clip.volume_pct,
                speed: clip.speed,
            };
            let entity = match clip.kind {
                ClipKind::Music(asset) => {
                    // ExternalMusicAsset loops internally; keep ONCE so Bevy
                    // does not double-restart it, while applying pitch speed.
                    let settings = PlaybackSettings::ONCE.with_speed(clip.speed);
                    commands
                        .spawn((voice, AudioPlayer(music_assets.add(asset)), settings))
                        .id()
                }
                ClipKind::BoundedMusic(asset) => {
                    // BoundedMusicAsset handles looping internally via LoopedDecoder.
                    let settings = PlaybackSettings::ONCE.with_speed(clip.speed);
                    commands
                        .spawn((
                            voice,
                            AudioPlayer(bounded_music_assets.add(asset)),
                            settings,
                        ))
                        .id()
                }
                ClipKind::Pcm(asset) => {
                    // Bounded single-slot looping SFX: `player.entity` replaces
                    // and despawns any prior voice on stop/replace/reload.
                    let settings = if clip.looping {
                        PlaybackSettings::LOOP.with_speed(clip.speed)
                    } else {
                        PlaybackSettings::ONCE.with_speed(clip.speed)
                    };
                    commands
                        .spawn((voice, AudioPlayer(pcm_assets.add(asset)), settings))
                        .id()
                }
            };
            player.entity = Some(entity);
        }
    }
    while let Some(chime) = output.pending_ui.pop_front() {
        if output.levels.chip.muted || chime_gain_pct(chime, &output.settings).is_none() {
            continue;
        }
        let pcm = match output.ui_chimes.clip(chime) {
            Ok(pcm) => pcm,
            Err(err) => {
                eprintln!("ui chime render failed ({chime:?}): {err}");
                continue;
            }
        };
        if let Some(previous) = output.ui_voices[chime.index()].take()
            && let Ok(mut ec) = commands.get_entity(previous)
        {
            ec.despawn();
        }
        let entity = commands
            .spawn((
                Voice::Ui(chime),
                AudioPlayer(pcm_assets.add(PcmAudioAsset::one_shot(pcm))),
                PlaybackSettings::DESPAWN,
            ))
            .id();
        output.ui_voices[chime.index()] = Some(entity);
    }
}

fn sync_controls(
    output: Res<Output>,
    mut players: Query<(&Voice, &mut PlaybackSettings, Option<&mut AudioSink>)>,
) {
    for (&voice, mut settings, sink) in &mut players {
        let (linear_gain, speed) = match voice {
            // The chip applies its own master, FM and PSG mix.
            Voice::Chip => (1.0_f32, 1.0_f32),
            Voice::File { speed, .. } if output.levels.chip.muted => (0.0_f32, speed),
            Voice::Ui(_) if output.levels.chip.muted => (0.0_f32, 1.0_f32),
            Voice::File {
                channel: Channel::Music,
                volume_pct,
                speed,
            } => (
                (f32::from(output.levels.music_pct) / 100.0)
                    * (f32::from(volume_pct.min(200)) / 100.0),
                speed,
            ),
            Voice::File {
                channel: Channel::Effect,
                volume_pct,
                speed,
            } => (
                (f32::from(output.levels.effect_pct) / 100.0)
                    * (f32::from(volume_pct.min(200)) / 100.0),
                speed,
            ),
            Voice::Ui(chime) => (
                f32::from(chime_gain_pct(chime, &output.settings).unwrap_or(0)) / 100.0,
                1.0_f32,
            ),
        };
        let volume = Volume::Linear(linear_gain);
        let paused = output.paused
            && !matches!(
                voice,
                Voice::File {
                    channel: Channel::Effect,
                    ..
                } | Voice::Ui(_)
            );
        // PlaybackSettings applies only when Bevy constructs the sink. Keep
        // existing players and players awaiting their first device in sync.
        if settings.volume != volume || settings.paused != paused || settings.speed != speed {
            settings.volume = volume;
            settings.paused = paused;
            settings.speed = speed;
            if let Some(mut sink) = sink {
                sink.set_volume(volume);
                sink.set_speed(speed);
                if paused {
                    sink.pause();
                } else {
                    sink.play();
                }
            }
        }
    }
}
