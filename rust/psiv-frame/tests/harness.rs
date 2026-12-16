//! Exercise both sides of the host boundary on the same sandbox session.
mod harness {
    mod campaign;
    mod ending;
    mod launch;
    mod state;
    mod stepper;
    mod tape;
    mod tape_controls;
}

#[path = "support/display_overlays.rs"]
mod display_overlays;
#[path = "support/sandbox_pictures.rs"]
mod sandbox_pictures;
use sandbox_pictures::SandboxPictures;

use psiv_data::{BattleFiles, CommandUiArt, DataSceneProgram, GameData, PackOverlay};
use psiv_frame::battle::stage::Stage;
use psiv_frame::harness::{BootOptions, LaunchSelectors, boot_session};
use psiv_frame::presenter::PresentationState;
use psiv_runtime::Session;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;

fn selectors_from(env: &[(&str, &str)], args: &[&str]) -> LaunchSelectors {
    LaunchSelectors::from_lookup(
        |name| {
            env.iter()
                .find_map(|(key, value)| (*key == name).then(|| OsString::from(*value)))
        },
        args.iter().map(OsString::from),
    )
}

fn compile_scenes(scripts: &[&str]) -> BTreeMap<u16, DataSceneProgram> {
    let mut map = BTreeMap::new();
    for src in scripts {
        let program = psiv_data::parse_scene_script(src).expect("compile scene script");
        map.insert(program.event_id, program);
    }
    map
}

fn sandbox_host_at(
    pack: &Path,
    selectors: &LaunchSelectors,
    mod_scenes: Option<&BTreeMap<u16, DataSceneProgram>>,
) -> (SandboxPictures, Session, PresentationState) {
    let data = GameData::load(pack).expect("sandbox data loads");
    let options = BootOptions {
        mod_scenes,
        ..BootOptions::default()
    };
    let session = boot_session(data, selectors, &options)
        .expect("sandbox boots")
        .session;
    with_stage(pack, session)
}

fn with_stage(pack: &Path, mut session: Session) -> (SandboxPictures, Session, PresentationState) {
    let overlay = PackOverlay::base(pack);
    let assets = SandboxPictures::new(overlay.clone());
    let files = BattleFiles::load_overlay(&overlay).expect("sandbox battle files load");
    session
        .enable_battles(&files)
        .expect("sandbox battles enable");
    let command_art = CommandUiArt::load_overlay(&overlay).expect("sandbox command art loads");
    let stage = Stage::load_with(
        &overlay,
        &assets,
        session.runtime().dialogue_pack(),
        &command_art,
    )
    .expect("sandbox stage loads");
    let mut presenter = PresentationState::default();
    presenter.set_stage(stage);
    assert!(presenter.configure_manifest(&overlay).is_empty());
    let _ = presenter.enter_field(&session);
    (assets, session, presenter)
}
