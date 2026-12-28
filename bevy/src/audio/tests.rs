use super::*;
use crate::{
    controls::default_sandbox_pack,
    isolation::IsolatedPaths,
    session_host::{BootConfig, DisplayPath},
};
use std::fs;
use std::path::PathBuf;

pub(super) struct Scratch(pub(super) PathBuf);

impl Scratch {
    pub(super) fn new(label: &str) -> Self {
        let path = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "psiv-window-sound-{}-{label}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        fs::create_dir(&path).unwrap();
        crate::isolation::set_dir_private_mode(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

pub(super) fn wav_bytes(channels: u16, sample_rate: u32, samples: &[i16]) -> Vec<u8> {
    kit_audio::pcm::encode_wav_pcm16(channels, sample_rate, samples).expect("wav encodes")
}

fn sandbox(root: &Scratch) -> App {
    let pack_dir = default_sandbox_pack();
    let scratch_dir = root.0.join("run");
    let paths = IsolatedPaths::create(&pack_dir, &scratch_dir).unwrap();
    let config = BootConfig {
        pack_dir,
        scratch_dir,
        start_at_title: true,
        enable_battles: true,
        mount_battle_stage: true,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    };
    let state = PsivSessionResource::load(&config, &paths).unwrap();
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_resource::<ButtonInput<KeyCode>>()
        .insert_resource(state)
        .add_systems(FixedUpdate, step_session_system);
    // Exercise the real players without opening a device or running its
    // PostUpdate stage. Pending players must also work in a silent window.
    install(&mut app, AudioSettings::default()).unwrap();
    app
}

fn players(world: &mut World) -> usize {
    world.query::<&Voice>().iter(world).count()
}

#[test]
fn boot_and_every_fixed_tick_are_consumed_before_the_next_render() {
    let root = Scratch::new("ticks");
    let mut app = sandbox(&root);
    let world = app.world_mut();
    assert_eq!(world.resource::<Output>().last_tick, Some(0));
    assert_eq!(players(world), 1);
    for step in 1..=4 {
        world.run_schedule(FixedUpdate);
        assert_eq!(world.resource::<PsivSessionResource>().clock().steps, step);
        assert_eq!(world.resource::<Output>().last_tick, Some(step));
    }
    world.run_schedule(Update);
    world.run_schedule(Update);
    assert_eq!(world.resource::<Output>().last_tick, Some(4));
    assert_eq!(players(world), 1);
}

fn fixture(root: &Scratch) -> PackOverlay {
    for name in ["bgm/0x81.wav", "sfx/0xB5.wav"] {
        let path = root.0.join("audio").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, wav_bytes(1, 22_050, &[-1000, 1000])).unwrap();
    }
    PackOverlay::base(&root.0)
}

fn send(world: &mut World, pack: &PackOverlay, step: u64, events: &[HostAudio]) {
    world.resource_mut::<Output>().dispatch(step, events, pack);
    world.run_schedule(Update);
}

fn handles(world: &World) -> (Entity, Entity) {
    let external = &world.resource::<Output>().external;
    (
        external.music.entity.unwrap(),
        external.effect.entity.unwrap(),
    )
}

fn check(world: &World, id: Entity, gain: f32, paused: bool) {
    let settings = world.get::<PlaybackSettings>(id).unwrap();
    assert_eq!(settings.volume.to_linear(), gain);
    assert_eq!(settings.paused, paused);
    if let Some(sink) = world.get::<AudioSink>(id) {
        assert_eq!(sink.volume().to_linear(), gain);
        assert_eq!(sink.is_paused(), paused);
    }
}

#[test]
fn silent_windows_bound_players_and_keep_effects_separate_from_music_pause() {
    use HostAudio::*;
    let root = Scratch::new("external");
    let pack = fixture(&root);
    let mut app = sandbox(&root);
    let world = app.world_mut();
    let window = world
        .spawn((
            Window {
                focused: true,
                ..default()
            },
            PrimaryWindow,
        ))
        .id();
    world.resource_mut::<Output>().settings = AudioSettings {
        master_pct: 81,
        bgm_pct: 50,
        sfx_pct: 25,
        mute_on_unfocus: true,
        ..default()
    };

    // A single frame can request a song, effect and music pause in order.
    send(
        world,
        &pack,
        1,
        &[TitleSound(0x81), UiSfx(0xB5), PauseMusic],
    );
    let (music, effect) = handles(world);
    let chip = world
        .query_filtered::<Entity, With<AudioPlayer<SingleUseStreamAsset>>>()
        .single(world)
        .unwrap();
    assert_eq!(players(world), 3);
    check(world, music, 0.4, true);
    check(world, effect, 0.2, false);
    check(world, chip, 1.0, true);
    send(
        world,
        &pack,
        1,
        &[ResumeMusic, Play(psiv_sound::SOUND_STOP_ALL)],
    );
    assert_eq!(handles(world), (music, effect), "same tick replayed");
    check(world, music, 0.4, true);

    // Offline sinks exercise updates to already playing streams independently
    // of the settings that Bevy consults when creating a player.
    let queues = [music, effect, chip].map(|id| {
        let (sink, queue) = rodio::Player::new();
        let mut sink = AudioSink::new(sink);
        let settings = world.get::<PlaybackSettings>(id).unwrap();
        sink.set_volume(settings.volume);
        if settings.paused {
            sink.pause();
        }
        world.entity_mut(id).insert(sink);
        queue
    });
    world.get_mut::<Window>(window).unwrap().focused = false;
    send(world, &pack, 2, &[ResumeMusic]);
    check(world, music, 0.0, false);
    check(world, effect, 0.0, false);
    check(world, chip, 1.0, false);
    assert!(world.resource::<Output>().levels.chip.muted);
    world.get_mut::<Window>(window).unwrap().focused = true;
    send(world, &pack, 3, &[PauseMusic]);
    check(world, music, 0.4, true);
    check(world, effect, 0.2, false);
    check(world, chip, 1.0, true);
    assert!(!world.resource::<Output>().levels.chip.muted);

    for tick in 4..20 {
        let old = handles(world);
        send(world, &pack, tick, &[PlayMapMusic(0x81), CampSfx(0xB5)]);
        let new = handles(world);
        assert_ne!(old.0, new.0);
        assert_ne!(old.1, new.1);
        assert_eq!(players(world), 3);
        check(world, new.0, 0.4, true);
        check(world, new.1, 0.2, false);
    }
    send(world, &pack, 20, &[Play(0xFC)]);
    assert_eq!(players(world), 2);
    assert!(world.resource::<Output>().external.music.entity.is_some());
    send(world, &pack, 21, &[Play(psiv_sound::SOUND_STOP_ALL)]);
    assert_eq!(players(world), 1);
    drop(queues);
}

#[test]
fn custom_audio_settings_and_multi_step_audio_queue_dispatch_all_cues_in_order() {
    use crate::windowed::WindowStepControl;
    use psiv_data::{AudioSourceMode, GameplaySettings};

    let root = Scratch::new("custom-queued");
    let custom = AudioSettings {
        source_mode: AudioSourceMode::ChipOnly,
        master_pct: 60,
        fm_pct: 50,
        psg_pct: 25,
        bgm_pct: 40,
        sfx_pct: 20,
        muted: true,
        mono: true,
        ui_sfx_enabled: false,
        mute_on_unfocus: true,
    };

    let pack_dir = default_sandbox_pack();
    let scratch_dir = root.0.join("run");
    let paths = IsolatedPaths::create(&pack_dir, &scratch_dir).unwrap();
    let config = BootConfig {
        pack_dir,
        scratch_dir,
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: true,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    };
    let state = PsivSessionResource::load(&config, &paths).unwrap();
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_resource::<ButtonInput<KeyCode>>()
        .insert_resource(WindowStepControl::from_settings(
            &GameplaySettings {
                turbo_multiplier: 3,
                always_turbo: true,
                ..GameplaySettings::default()
            },
            None,
        ))
        .insert_resource(state)
        .add_systems(FixedUpdate, step_session_system);
    install(&mut app, custom.clone()).unwrap();

    let world = app.world_mut();
    assert_eq!(world.resource::<Output>().settings, custom);
    assert_eq!(
        world.resource::<Output>().levels,
        OutputLevels::new(&custom, false)
    );

    // One FixedUpdate runs 3 steps on field; queued effects across steps must drain together.
    world.run_schedule(FixedUpdate);
    assert_eq!(world.resource::<PsivSessionResource>().clock().steps, 3);
    assert_eq!(world.resource::<Output>().last_tick, Some(3));
    assert!(
        world
            .resource_mut::<PsivSessionResource>()
            .take_pending_audio()
            .is_empty()
    );

    // Queueing preserves cues even when a subsequent step produces zero audio,
    // and replays FIFO order across multiple steps before Output observes.
    let signal_frame = |action: psiv_runtime::DialogueAction| {
        let mut frame = psiv_runtime::Frame::default();
        frame.mode = psiv_runtime::FrameMode::Field;
        frame
            .signals
            .push(psiv_runtime::DialogueSignal::Action(action));
        frame
    };

    assert!(!world.resource::<Output>().paused);
    world
        .resource_mut::<PsivSessionResource>()
        .observe_synthetic_frame_for_test(signal_frame(psiv_runtime::DialogueAction::PauseMusic));
    world
        .resource_mut::<PsivSessionResource>()
        .observe_synthetic_frame_for_test(psiv_runtime::Frame::default());
    assert_eq!(world.resource::<PsivSessionResource>().clock().steps, 5);
    assert!(
        world
            .resource::<PsivSessionResource>()
            .last_effects()
            .expect("step 5 effects")
            .audio
            .is_empty()
    );
    world.resource_scope::<Output, _>(|world, mut output| {
        output.observe(&mut world.resource_mut::<PsivSessionResource>());
    });
    assert_eq!(world.resource::<Output>().last_tick, Some(5));
    assert!(world.resource::<Output>().paused);
    assert!(
        world
            .resource_mut::<PsivSessionResource>()
            .take_pending_audio()
            .is_empty()
    );

    // Step 6 queues PauseMusic, step 7 queues ResumeMusic, and step 8 overwrites
    // last_effects with a silent frame; observing step 8 must execute ResumeMusic last.
    world
        .resource_mut::<PsivSessionResource>()
        .observe_synthetic_frame_for_test(signal_frame(psiv_runtime::DialogueAction::PauseMusic));
    world
        .resource_mut::<PsivSessionResource>()
        .observe_synthetic_frame_for_test(signal_frame(psiv_runtime::DialogueAction::ResumeMusic));
    world
        .resource_mut::<PsivSessionResource>()
        .observe_synthetic_frame_for_test(psiv_runtime::Frame::default());
    assert_eq!(world.resource::<PsivSessionResource>().clock().steps, 8);
    assert!(
        world
            .resource::<PsivSessionResource>()
            .last_effects()
            .expect("step 8 effects")
            .audio
            .is_empty()
    );
    world.resource_scope::<Output, _>(|world, mut output| {
        output.observe(&mut world.resource_mut::<PsivSessionResource>());
    });
    assert_eq!(world.resource::<Output>().last_tick, Some(8));
    assert!(!world.resource::<Output>().paused);
    assert!(
        world
            .resource_mut::<PsivSessionResource>()
            .take_pending_audio()
            .is_empty()
    );
}

#[test]
fn return_to_title_enqueues_fade_out_and_stops_external_music_without_stepping() {
    let root = Scratch::new("title-stop");
    let pack = fixture(&root);
    let pack_dir = default_sandbox_pack();
    let scratch_dir = root.0.join("run");
    let paths = IsolatedPaths::create(&pack_dir, &scratch_dir).unwrap();
    let config = BootConfig {
        pack_dir,
        scratch_dir,
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: true,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    };
    let state = PsivSessionResource::load(&config, &paths).unwrap();
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_resource::<ButtonInput<KeyCode>>()
        .insert_resource(state)
        .add_systems(FixedUpdate, step_session_system);
    install(&mut app, AudioSettings::default()).unwrap();

    let world = app.world_mut();
    send(world, &pack, 1, &[HostAudio::PlayMapMusic(0x81)]);
    assert!(world.resource::<Output>().external.music.entity.is_some());
    assert_eq!(players(world), 2);

    let steps_before = world.resource::<PsivSessionResource>().clock().steps;
    assert!(
        world
            .resource_mut::<PsivSessionResource>()
            .return_to_title()
    );
    assert_eq!(
        world.resource::<PsivSessionResource>().clock().steps,
        steps_before
    );
    assert_eq!(
        world
            .resource::<PsivSessionResource>()
            .last_effects()
            .expect("return_to_title effects")
            .audio,
        vec![HostAudio::Play(0xFB)]
    );

    // Non-step return_to_title cues still flush on Update even if FixedUpdate did not step.
    world.run_schedule(Update);
    assert!(world.resource::<Output>().external.music.entity.is_none());
    assert_eq!(players(world), 1);
    assert!(
        world
            .resource_mut::<PsivSessionResource>()
            .take_pending_audio()
            .is_empty()
    );
}

#[test]
fn apply_settings_updates_live_chip_mix_and_external_volumes() {
    let root = Scratch::new("live-settings");
    let pack = fixture(&root);
    let mut app = sandbox(&root);
    let world = app.world_mut();
    world.spawn((
        Window {
            focused: true,
            ..default()
        },
        PrimaryWindow,
    ));

    send(
        world,
        &pack,
        1,
        &[HostAudio::PlayMapMusic(0x81), HostAudio::CampSfx(0xB5)],
    );
    let (music, effect) = handles(world);
    check(world, music, 1.0, false);
    check(world, effect, 1.0, false);

    let updated = AudioSettings {
        master_pct: 50,
        fm_pct: 40,
        psg_pct: 30,
        bgm_pct: 60,
        sfx_pct: 80,
        mono: true,
        mute_on_unfocus: false,
        ..AudioSettings::default()
    };
    world
        .resource_mut::<Output>()
        .apply_settings(updated.clone(), true);
    world.run_schedule(Update);

    assert_eq!(world.resource::<Output>().settings, updated);
    let expected = OutputLevels::new(&updated, false);
    assert_eq!(world.resource::<Output>().levels, expected);
    check(world, music, f32::from(expected.music_pct) / 100.0, false);
    check(world, effect, f32::from(expected.effect_pct) / 100.0, false);

    let mut muted = updated;
    muted.muted = true;
    world.resource_mut::<Output>().apply_settings(muted, true);
    world.run_schedule(Update);
    check(world, music, 0.0, false);
    check(world, effect, 0.0, false);
}

#[test]
fn ui_chimes_play_in_standby_respect_toggles_and_replace_prior_entities() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()));
    let settings = AudioSettings {
        master_pct: 80,
        fm_pct: 60,
        psg_pct: 50,
        ui_sfx_enabled: true,
        mute_on_unfocus: true,
        ..AudioSettings::default()
    };
    install_standby(&mut app, settings.clone(), true);
    let win = app
        .world_mut()
        .spawn((
            Window {
                focused: true,
                ..default()
            },
            PrimaryWindow,
        ))
        .id();

    app.world_mut()
        .resource_mut::<Output>()
        .play_ui_chime(UiChime::Confirm);
    app.world_mut().run_schedule(Update);
    let first_confirm = app.world().resource::<Output>().ui_voices[UiChime::Confirm.index()]
        .expect("confirm voice spawned without session");
    let expected_confirm = f32::from(chime_gain_pct(UiChime::Confirm, &settings).unwrap()) / 100.0;
    check(app.world(), first_confirm, expected_confirm, false);

    // Chimes continue playing even while gameplay music is paused, and re-triggers replace prior entity.
    app.world_mut().resource_mut::<Output>().paused = true;
    app.world_mut()
        .resource_mut::<Output>()
        .play_ui_chime(UiChime::Confirm);
    app.world_mut().run_schedule(Update);
    let second_confirm = app.world().resource::<Output>().ui_voices[UiChime::Confirm.index()]
        .expect("replacement confirm voice");
    assert_ne!(first_confirm, second_confirm);
    assert!(app.world().get_entity(first_confirm).is_err());
    check(app.world(), second_confirm, expected_confirm, false);

    // Disabling ui_sfx_enabled suppresses Confirm/Move/Cancel while still allowing FM/PSG previews.
    let mut no_ui_sfx = settings.clone();
    no_ui_sfx.ui_sfx_enabled = false;
    {
        let world = app.world_mut();
        let mut out = world.resource_mut::<Output>();
        out.apply_settings(no_ui_sfx.clone(), true);
        out.play_ui_chime(UiChime::Move);
        out.play_ui_chime(UiChime::FmPreview);
        assert_eq!(out.pending_ui.len(), 2);
    }
    app.world_mut().run_schedule(Update);
    assert!(app.world().resource::<Output>().ui_voices[UiChime::Move.index()].is_none());
    let fm_entity = app.world().resource::<Output>().ui_voices[UiChime::FmPreview.index()]
        .expect("FM preview plays with ui_sfx_enabled=false");
    let expected_fm = f32::from(chime_gain_pct(UiChime::FmPreview, &no_ui_sfx).unwrap()) / 100.0;
    check(app.world(), fm_entity, expected_fm, false);
    assert!(players(app.world_mut()) <= 1 + UiChime::COUNT);

    // Window unfocus mutes active UI chime volume cleanly.
    app.world_mut()
        .entity_mut(win)
        .get_mut::<Window>()
        .unwrap()
        .focused = false;
    app.world_mut().run_schedule(Update);
    check(app.world(), fm_entity, 0.0, false);
}

#[test]
fn probe_host_audio_succeeds_without_hardware_device() {
    let (ok, detail) = probe_host_audio(&AudioSettings::default());
    assert!(ok, "{detail}");
    assert!(detail.contains("bevy_audio"), "{detail}");
}

#[test]
fn probe_host_audio_is_safe_across_short_lived_threads() {
    for _ in 0..2 {
        let (ok, detail) = std::thread::spawn(|| probe_host_audio(&AudioSettings::default()))
            .join()
            .expect("probe_host_audio thread should not panic");
        assert!(ok, "{detail}");
        assert!(detail.contains("bevy_audio"), "{detail}");
    }
}

#[test]
fn queued_chimes_use_updated_settings_applied_before_update_players() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()));
    let mut settings = AudioSettings {
        master_pct: 80,
        fm_pct: 0,
        psg_pct: 80,
        ui_sfx_enabled: true,
        ..AudioSettings::default()
    };
    install_standby(&mut app, settings.clone(), true);

    // Chime queued before SyncSettings raises fm_pct from 0% -> 60% still plays at the new gain.
    {
        let mut out = app.world_mut().resource_mut::<Output>();
        out.play_ui_chime(UiChime::FmPreview);
        settings.fm_pct = 60;
        out.apply_settings(settings.clone(), true);
    }
    app.world_mut().run_schedule(Update);
    let fm_entity = app.world().resource::<Output>().ui_voices[UiChime::FmPreview.index()]
        .expect("queued FmPreview should use updated fm_pct");
    let expected = f32::from(chime_gain_pct(UiChime::FmPreview, &settings).unwrap()) / 100.0;
    check(app.world(), fm_entity, expected, false);

    // Conversely, turning ui_sfx_enabled off in the same frame suppresses a queued Move chime.
    {
        let mut out = app.world_mut().resource_mut::<Output>();
        out.play_ui_chime(UiChime::Move);
        settings.ui_sfx_enabled = false;
        out.apply_settings(settings, true);
    }
    app.world_mut().run_schedule(Update);
    assert!(app.world().resource::<Output>().ui_voices[UiChime::Move.index()].is_none());
}

#[test]
fn audio_cue_table_preserves_volume_pct_pitch_and_looping_sfx_lifecycle() {
    use bevy::audio::PlaybackMode;
    use psiv_data::AudioSourceMode;
    use psiv_data::mods::{init_mod_dir, load_paths};
    use serde_json::json;

    let root = Scratch::new("cue-table-bevy");
    let mod_dir = root.0.join("cue-mod");
    init_mod_dir(
        &mod_dir,
        &json!({
            "schema_version": 1,
            "id": "cue-mod",
            "name": "Cue Mod",
            "version": "1.0.0",
            "kind": "overlay"
        }),
    )
    .unwrap();
    fs::create_dir_all(mod_dir.join("patches/audio_cues")).unwrap();
    fs::create_dir_all(mod_dir.join("assets/audio/custom")).unwrap();
    fs::write(
        mod_dir.join("patches/audio_cues/cues.json"),
        serde_json::to_vec(&json!({
            "cues": {
                "sfx.0xB5": {
                    "bus": "sfx",
                    "asset_stem": "audio/custom/loop_fx",
                    "volume_pct": 150,
                    "pitch_cents": 1200,
                    "looping": true
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    // Minimal valid mono 16-bit PCM WAV file (4 samples).
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&44u32.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&22050u32.to_le_bytes());
    wav.extend_from_slice(&44100u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&8u32.to_le_bytes());
    wav.extend_from_slice(&[0u8; 8]);
    fs::write(mod_dir.join("assets/audio/custom/loop_fx.wav"), &wav).unwrap();

    let (overlay, _) = load_paths(&default_sandbox_pack(), &[mod_dir]).unwrap();
    let mut app = sandbox(&root);
    let world = app.world_mut();
    world.spawn((
        Window {
            focused: true,
            ..default()
        },
        PrimaryWindow,
    ));
    let settings = AudioSettings {
        source_mode: AudioSourceMode::ModThenChip,
        master_pct: 50,
        sfx_pct: 80,
        mute_on_unfocus: true,
        ..AudioSettings::default()
    };
    world
        .resource_mut::<Output>()
        .apply_settings(settings.clone(), true);

    send(world, &overlay, 1, &[HostAudio::CampSfx(0xB5)]);
    let effect_entity = world
        .resource::<Output>()
        .external
        .effect
        .entity
        .expect("looping SFX cue should spawn");
    let ps = world.get::<PlaybackSettings>(effect_entity).unwrap();
    assert!(matches!(ps.mode, PlaybackMode::Loop));
    // master 50% * sfx 80% = 40% channel, times cue 150% = 0.60 linear gain!
    assert!(
        (ps.volume.to_linear() - 0.60).abs() < 1e-4,
        "{:?}",
        ps.volume
    );
    // +1200 cents = 2.0x speed!
    assert!((ps.speed - 2.0).abs() < 1e-4, "speed={}", ps.speed);

    // Focus loss mutes while preserving per-cue volume_pct upon refocus!
    world
        .query_filtered::<&mut Window, With<PrimaryWindow>>()
        .single_mut(world)
        .unwrap()
        .focused = false;
    world.run_schedule(Update);
    let muted_ps = world.get::<PlaybackSettings>(effect_entity).unwrap();
    assert_eq!(muted_ps.volume.to_linear(), 0.0);

    world
        .query_filtered::<&mut Window, With<PrimaryWindow>>()
        .single_mut(world)
        .unwrap()
        .focused = true;
    world.run_schedule(Update);
    let restored_ps = world.get::<PlaybackSettings>(effect_entity).unwrap();
    assert!(
        (restored_ps.volume.to_linear() - 0.60).abs() < 1e-4,
        "cue volume_pct must persist across focus changes: {:?}",
        restored_ps.volume
    );

    // Retail StopSFX (0xFC) cleanly stops and despawns the looping SFX.
    send(world, &overlay, 2, &[HostAudio::Play(0xFC)]);
    assert!(world.resource::<Output>().external.effect.entity.is_none());

    // Starting looping external music + SFX under ModThenChip and switching to
    // ChipOnly must stop and despawn ALL external voices immediately.
    send(world, &overlay, 3, &[HostAudio::CampSfx(0xB5)]);
    assert!(world.resource::<Output>().external.effect.entity.is_some());
    let mut chip_only = settings;
    chip_only.source_mode = AudioSourceMode::ChipOnly;
    world
        .resource_mut::<Output>()
        .apply_settings(chip_only, true);
    world.run_schedule(Update);
    assert!(
        world.resource::<Output>().external.effect.entity.is_none(),
        "switching to ChipOnly must immediately stop active looping external SFX"
    );
    assert!(
        world.resource::<Output>().external.music.entity.is_none(),
        "switching to ChipOnly must immediately stop active external music"
    );
}

#[test]
fn bounded_music_streams_from_in_memory_bytes_without_short_sfx_decode_cap() {
    use crate::audio::source::BoundedMusicSource;
    use psiv_data::AudioSourceMode;
    use psiv_data::mods::{init_mod_dir, load_paths};
    use rodio::Source as _;
    use serde_json::json;

    // 1. Direct BoundedMusicSource streaming check (looped + non-looped) with
    //    real PCM WAV bytes — never calls File::open or decode_audio_bytes.
    let wav = wav_bytes(2, 44_100, &[1000, -1000, 2000, -2000]);
    let mut looped = BoundedMusicSource::from_bytes(wav.clone(), Some("wav"), true).unwrap();
    assert_eq!(looped.channels().get(), 2);
    assert_eq!(looped.sample_rate().get(), 44_100);
    // Reading more samples than one cycle proves internal looped streaming works.
    let streamed: Vec<f32> = looped.by_ref().take(12).collect();
    assert_eq!(streamed.len(), 12);
    assert!(streamed.iter().all(|s| s.is_finite()));

    let mut once = BoundedMusicSource::from_bytes(wav.clone(), Some("wav"), false).unwrap();
    let finite: Vec<f32> = once.by_ref().collect();
    assert_eq!(finite.len(), 4);

    // Zero sample rate, corrupt RIFF/WAVE, and truncated WAV headers are rejected cleanly via hound.
    let mut bad_rate = wav.clone();
    bad_rate[24..28].copy_from_slice(&0u32.to_le_bytes());
    assert!(BoundedMusicSource::from_bytes(bad_rate, Some("wav"), true).is_err());

    let corrupt_wav = b"RIFF\x24\x00\x00\x00WAVEjunk\x04\x00\x00\x00\x00\x00\x00\x00".to_vec();
    assert!(BoundedMusicSource::from_bytes(corrupt_wav, Some("wav"), true).is_err());

    let mut truncated_wav = wav.clone();
    truncated_wav.pop();
    assert!(BoundedMusicSource::from_bytes(truncated_wav, Some("wav"), true).is_err());

    // 2. End-to-end music cue routing spawns BoundedMusicAsset cleanly without File::open.
    let root = Scratch::new("bounded-music-cue");
    let mod_dir = root.0.join("bgm-mod");
    init_mod_dir(
        &mod_dir,
        &json!({
            "schema_version": 1,
            "id": "bgm-mod",
            "name": "BGM Mod",
            "version": "1.0.0",
            "kind": "overlay"
        }),
    )
    .unwrap();
    fs::create_dir_all(mod_dir.join("patches/audio_cues")).unwrap();
    fs::create_dir_all(mod_dir.join("assets/audio/bgm")).unwrap();
    fs::write(mod_dir.join("assets/audio/bgm/theme.wav"), &wav).unwrap();
    fs::write(
        mod_dir.join("patches/audio_cues/bgm.json"),
        serde_json::to_vec(&json!({
            "cues": {
                "bgm.0x81": {
                    "bus": "music",
                    "asset_stem": "audio/bgm/theme",
                    "looping": true
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let (overlay, _) = load_paths(&default_sandbox_pack(), &[mod_dir]).unwrap();
    let mut app = sandbox(&root);
    let world = app.world_mut();
    world.resource_mut::<Output>().apply_settings(
        AudioSettings {
            source_mode: AudioSourceMode::ModThenChip,
            ..AudioSettings::default()
        },
        true,
    );
    send(world, &overlay, 1, &[HostAudio::PlayMapMusic(0x81)]);
    let music_entity = world
        .resource::<Output>()
        .external
        .music
        .entity
        .expect("bounded music cue should spawn");
    assert!(
        world
            .get::<AudioPlayer<BoundedMusicAsset>>(music_entity)
            .is_some(),
        "music cue from BoundedPackSource must spawn streaming BoundedMusicAsset"
    );
}
