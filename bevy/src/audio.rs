//! Desktop sound output. Only the window mounts this bridge. The presenter
//! supplies ordered requests and the audio device clocks the synthesizer.

mod source;
#[cfg(test)]
mod tests;

use bevy::audio::{AddAudioSource, AudioSinkPlayback, Volume};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use psiv_data::{AudioSettings, PackOverlay, SoundFiles};
use psiv_frame::presenter::{AudioAction, HostAudio};
use psiv_sound::playback::{Channel, CueRouter, OutputLevels};
use psiv_sound::{SoundBank, SoundMachine};

use self::source::{Change, Chip, Clip, External};
use crate::session_host::{HostUpdateSet, PsivSessionResource, step_session_system};

#[derive(Resource)]
pub(crate) struct Output {
    chip: Chip,
    external: External,
    router: CueRouter,
    settings: AudioSettings,
    levels: OutputLevels,
    paused: bool,
    last_tick: Option<u64>,
}

impl Output {
    fn new(bank: SoundBank, files: &SoundFiles, settings: AudioSettings) -> Self {
        let mut machine = SoundMachine::new();
        machine.load_bank(bank);
        let levels = OutputLevels::new(&settings, false);
        machine.set_mix(levels.chip);
        Self {
            chip: Chip::new(machine),
            external: External::default(),
            router: CueRouter::new(files),
            settings,
            levels,
            paused: false,
            last_tick: None,
        }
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
        self.settings = settings;
        self.focus(focused);
    }

    pub(crate) fn reload(
        &mut self,
        bank: SoundBank,
        files: &SoundFiles,
        state: &mut PsivSessionResource,
    ) {
        self.chip.reload_bank(bank);
        self.chip.set_mix(self.levels.chip);
        self.external.clear_for_reload();
        self.router = CueRouter::new(files);
        self.paused = false;
        self.last_tick = None;
        let tick = state.clock().steps;
        let initial_events = state.enable_audio_queue();
        self.dispatch(tick, &initial_events, state.pack());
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
    File(Channel),
}

/// Checks the mounted pack's sound bank without touching any audio device.
pub(crate) fn validate(app: &App) -> Result<(), String> {
    let state = app.world().resource::<PsivSessionResource>();
    let files = state.session().runtime().data().sound();
    sound_bank(files).map(|_| ())
}

fn register_output_systems(app: &mut App, output: Output, register_audio_sources: bool) {
    if register_audio_sources {
        app.add_audio_source::<Chip>().add_audio_source::<Clip>();
    } else {
        app.init_asset::<Chip>().init_asset::<Clip>();
    }
    let chip = app
        .world_mut()
        .resource_mut::<Assets<Chip>>()
        .add(output.chip.clone());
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
                .after(HostUpdateSet::SyncSettings)
                .run_if(resource_exists::<PsivSessionResource>),
        );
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
    let output = Output::new(SoundBank::default(), &SoundFiles::default(), audio_settings);
    register_output_systems(app, output, register_audio_sources);
}

fn install_inner(
    app: &mut App,
    audio_settings: AudioSettings,
    register_audio_sources: bool,
) -> Result<(), String> {
    let (mut output, tick, initial_events, pack) = {
        let mut state = app.world_mut().resource_mut::<PsivSessionResource>();
        let files = state.session().runtime().data().sound();
        let bank = sound_bank(files)?;
        let output = Output::new(bank, files, audio_settings);
        let tick = state.clock().steps;
        let initial_events = state.enable_audio_queue();
        let pack = state.pack().clone();
        (output, tick, initial_events, pack)
    };
    output.dispatch(tick, &initial_events, &pack);
    register_output_systems(app, output, register_audio_sources);
    Ok(())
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
    mut state: ResMut<PsivSessionResource>,
    mut output: ResMut<Output>,
    mut clips: ResMut<Assets<Clip>>,
    window: Query<&Window, With<PrimaryWindow>>,
) {
    output.observe_pending(&mut state);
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
            // Music already loops in its decoder. Replacing the previous
            // entity also bounds the player count if no device is available.
            let entity = commands
                .spawn((
                    Voice::File(channel),
                    AudioPlayer(clips.add(clip)),
                    PlaybackSettings::ONCE,
                ))
                .id();
            player.entity = Some(entity);
        }
    }
}

fn sync_controls(
    output: Res<Output>,
    mut players: Query<(&Voice, &mut PlaybackSettings, Option<&mut AudioSink>)>,
) {
    for (&voice, mut settings, sink) in &mut players {
        let gain = match voice {
            // The chip applies its own master, FM and PSG mix.
            Voice::Chip => 100,
            Voice::File(_) if output.levels.chip.muted => 0,
            Voice::File(Channel::Music) => output.levels.music_pct,
            Voice::File(Channel::Effect) => output.levels.effect_pct,
        };
        let volume = Volume::Linear(f32::from(gain) / 100.0);
        let paused = output.paused && !matches!(voice, Voice::File(Channel::Effect));
        // PlaybackSettings applies only when Bevy constructs the sink. Keep
        // existing players and players awaiting their first device in sync.
        if settings.volume != volume || settings.paused != paused {
            settings.volume = volume;
            settings.paused = paused;
            if let Some(mut sink) = sink {
                sink.set_volume(volume);
                if paused {
                    sink.pause();
                } else {
                    sink.play();
                }
            }
        }
    }
}
