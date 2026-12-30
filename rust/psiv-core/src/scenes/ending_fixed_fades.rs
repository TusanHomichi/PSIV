//! #659: fixed fades at their panel, window and credits boundaries.
use super::ending::ENDING;
use crate::{DialogueId, DialogueSource, DialogueWindow, PresentationOp, SceneOp};

/// Check ordered neighborhoods, not just the fade count. A census alone
/// cannot detect a fade moved across a panel, window or credits transition.
fn problems(ops: &[SceneOp]) -> Vec<&'static str> {
    use SceneOp::*;
    let mut problems = Vec::new();
    let mut check = |name, sequence: &[SceneOp]| {
        if !ops.windows(sequence.len()).any(|w| w == sequence) {
            problems.push(name);
        }
    };
    check(
        "entry fade before the retained intro window",
        &[
            PlaySound(0xAD),
            InitVramAndCram,
            FadeIn,
            SetRenderSpritesInCutscene(true),
            RunDialogue {
                source: DialogueSource::Entry(DialogueId(9)),
                window: DialogueWindow::EndingIntro,
            },
        ],
    );
    check(
        "intro teardown before the next Init",
        &[
            Presentation(PresentationOp::WindowDestroy { render_mode: 2 }),
            Presentation(PresentationOp::ReloadMapChunks),
            WaitFrames(120),
            InitVramAndCram,
            PlaySound(0xAF),
            FadeIn,
            PanelCreate(0x147),
        ],
    );
    check(
        "next panel uploaded before fade-in",
        &[
            RunDialogue {
                source: DialogueSource::Entry(DialogueId(0x0A)),
                window: DialogueWindow::Ending,
            },
            InitVramAndCram,
            PanelDestroyAll,
            WaitFrames(120),
            PanelCreate(0x14C),
            DmaPlanes,
            FadeIn,
            WaitFrames(120),
            PanelCreate(0x14D),
        ],
    );
    check(
        "final Start still gates clearing the game",
        &[WaitForStart, MarkGameCleared],
    );
    let fourth = ops.iter().position(|op| {
        matches!(
            op,
            Presentation(PresentationOp::DmaPlanesLoop { frames: 60 })
        )
    });
    if !fourth.is_some_and(|i| {
        matches!(
            ops.get(i + 1..i + 5),
            Some([
                InitVramAndCram,
                Presentation(PresentationOp::PaletteCopy { .. }),
                PanelCreate(0x171),
                DmaPlanes,
            ])
        )
    }) {
        problems.push("panel 171 follows the fourth Init");
    }
    let credits = ops
        .iter()
        .position(|op| matches!(op, Presentation(PresentationOp::EndingCreditsAssets { .. })));
    if !credits.is_some_and(|i| {
        matches!(
            ops.get(i.saturating_sub(3)..i + 4),
            Some([
                Presentation(PresentationOp::PaletteRestoreTone { frames: 60 }),
                WaitFrames(60),
                InitVramAndCram,
                Presentation(PresentationOp::EndingCreditsAssets { .. }),
                DmaPlanes,
                FadeIn,
                Presentation(PresentationOp::EndingCreditsStage { stage: 1, .. }),
            ])
        )
    }) {
        problems
            .push("credits Init after restore, DMA and fade-in after assets and before stage 1");
    }
    problems
}

#[test]
fn ending_fixed_fades_stay_at_their_retail_boundaries() {
    assert_eq!(problems(ENDING.ops), Vec::<&str>::new());
}

#[test]
fn reverted_or_misplaced_credits_fades_fail_the_boundary_check() {
    let assets = ENDING
        .ops
        .iter()
        .position(|op| {
            matches!(
                op,
                SceneOp::Presentation(PresentationOp::EndingCreditsAssets { .. })
            )
        })
        .unwrap();
    let mut reverted = ENDING.ops.to_vec();
    reverted.remove(assets + 2); // the credits fade-in
    reverted.remove(assets - 1); // its Init
    assert_eq!(
        problems(&reverted),
        ["credits Init after restore, DMA and fade-in after assets and before stage 1"]
    );
    // Moving either fade preserves the census but violates the boundary.
    for (a, b) in [(assets - 1, assets), (assets + 1, assets + 2)] {
        let mut moved = ENDING.ops.to_vec();
        moved.swap(a, b);
        assert_eq!(
            problems(&moved),
            ["credits Init after restore, DMA and fade-in after assets and before stage 1"]
        );
    }
}
