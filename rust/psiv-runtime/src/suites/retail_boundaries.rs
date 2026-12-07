//! Headless proofs for the deterministic retail boundary scenes.

use super::scene_harness::{drive_scene as drive_raw_scene, runtime_with_party};
use crate::{Runtime, RuntimeEvent};
use psiv_core::{CharId, Flag, SceneOp};

fn drive_scene(runtime: &mut Runtime, event: u16) -> Vec<RuntimeEvent> {
    drive_raw_scene(runtime, event, false)
}

#[test]
fn raja_sick_transcription_reaches_the_retail_handoff() {
    if crate::test_pack::path("manifest.json").is_none() {
        return;
    }

    let mut runtime = runtime_with_party(
        0x14C,
        [
            Some(CharId(0)),
            Some(CharId(3)),
            Some(CharId(5)),
            Some(CharId(7)),
            Some(CharId(8)),
        ],
    );
    let log = drive_scene(&mut runtime, 0x8012);

    assert!(runtime.game().is_set(Flag::event(0x94)));
    assert_eq!(runtime.map_id().0, 0x134);
    assert_eq!(
        runtime.game().party_members(),
        vec![CharId(0), CharId(3), CharId(5), CharId(7)]
    );
    assert!(log.iter().any(|item| {
        matches!(
            item,
            RuntimeEvent::ScenePresentation {
                op: SceneOp::Presentation {
                    op: psiv_core::PresentationOp::RajaSickArrangeParty { .. }
                },
                ..
            }
        )
    }));
}

#[test]
fn rykros_transcription_reaches_the_tower_flag() {
    if crate::test_pack::path("manifest.json").is_none() {
        return;
    }

    let mut runtime = runtime_with_party(0x002, [Some(CharId(0)), None, None, None, None]);
    let log = drive_scene(&mut runtime, 0x801B);

    assert!(runtime.game().is_set(Flag::event(0xD0)));
    assert!(log.iter().any(|item| {
        matches!(
            item,
            RuntimeEvent::ScenePresentation {
                op: SceneOp::PanelCreate { id: 0x18F },
                ..
            }
        )
    }));
    assert!(log.iter().any(|item| {
        matches!(
            item,
            RuntimeEvent::ScenePresentation {
                op: SceneOp::Presentation {
                    op: psiv_core::PresentationOp::RykrosPaletteCycle { .. }
                },
                ..
            }
        )
    }));
}
