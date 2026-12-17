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
    let data_len = u32::try_from(samples.len() * 2).expect("wav data fits in u32");
    let block_align = channels * 2;
    let byte_rate = sample_rate * u32::from(block_align);
    let mut wav = Vec::with_capacity(44 + samples.len() * 2);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&channels.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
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
    install(&mut app).unwrap();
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
        .query_filtered::<Entity, With<AudioPlayer<Chip>>>()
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
