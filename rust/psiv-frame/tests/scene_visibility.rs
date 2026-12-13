//! Ordered scene visibility uses the op's snapshot after the live scene ends.
//! Import the production renderer state without starting Godot or loading a ROM.

use psiv_frame::scene::SceneVisuals;
use psiv_frame::scene::planes::{PanelStack, RedFlash};

#[test]
fn an_ordered_panel_op_uses_its_snapshot_even_after_the_scene_ended() {
    let mut state = SceneVisuals::default();
    assert!(!state.scene_sprites_visible(true));
    assert!(state.sprites_visible(None, false));
    assert!(state.sprites_visible(None, true));
    assert!(state.scene_sprites_visible(false));
    state.set_vram_blanked(true);
    assert!(!state.scene_sprites_visible(false));
}

#[test]
fn alshline_destroy_loops_pop_lifo_and_commit_only_at_retail_dma_edges() {
    use psiv_core::{EventIndex, SceneOp, scene_for};

    let scene = scene_for(EventIndex(0x8005)).unwrap();
    let mut panels = PanelStack::default();
    let mut pops = Vec::new();
    let mut visible_before_pop = Vec::new();
    let mut destroy_edges = Vec::new();
    let mut pending_pops = 0;
    for op in scene.ops {
        match *op {
            SceneOp::PanelCreate(id) => panels.push(id),
            SceneOp::PanelDestroyLast => {
                let visible = panels.visible().to_vec();
                visible_before_pop.push(visible.clone());
                pops.push(panels.pop().expect("Alshline must not underflow"));
                pending_pops += 1;
                assert_eq!(panels.visible(), visible, "pop must wait for DMA");
            }
            SceneOp::DmaPlanes => {
                panels.dma();
                if pending_pops > 0 {
                    destroy_edges.push((pending_pops, panels.visible().to_vec()));
                    pending_pops = 0;
                }
            }
            _ => {}
        }
    }
    assert_eq!(pops, [0x1e, 0x1d, 0x1c, 0x1b, 0x1a, 0x20, 0x1f]);
    assert_eq!(destroy_edges, [(5, vec![]), (1, vec![0x1f]), (1, vec![])]);
    assert_eq!(
        visible_before_pop,
        [
            vec![0x1a, 0x1b, 0x1c, 0x1d, 0x1e],
            vec![0x1a, 0x1b, 0x1c, 0x1d, 0x1e],
            vec![0x1a, 0x1b, 0x1c, 0x1d, 0x1e],
            vec![0x1a, 0x1b, 0x1c, 0x1d, 0x1e],
            vec![0x1a, 0x1b, 0x1c, 0x1d, 0x1e],
            vec![0x1f, 0x20],
            vec![0x1f],
        ]
    );
    assert_eq!(pending_pops, 0);
}

#[test]
fn empty_panel_stack_reports_underflow_without_changing_visible_planes() {
    let mut panels = PanelStack::default();
    panels.push(0x1a);
    panels.dma();
    assert_eq!(panels.pop(), Some(0x1a));
    assert_eq!(panels.pop(), None);
    assert_eq!(panels.visible(), [0x1a]);
}

#[test]
fn a_buffer_clear_waits_for_dma_and_teardown_drops_both_copies() {
    let mut panels = PanelStack::default();
    panels.push(4);
    panels.push(4);
    assert!(panels.visible().is_empty());
    panels.dma();
    assert_eq!(panels.visible(), [4, 4]);
    panels.stage_clear();
    assert_eq!(panels.visible(), [4, 4]);
    panels.push(7);
    panels.dma();
    assert_eq!(panels.visible(), [7]);
    panels.push(8);
    panels.clear();
    assert!(panels.visible().is_empty());
    panels.dma();
    assert!(panels.visible().is_empty());
}

#[test]
fn overlapping_flashes_keep_the_longer_duration_and_redraw_the_last_tick() {
    let mut flash = RedFlash::default();
    flash.extend(0);
    assert!(!flash.tick());
    flash.extend(4);
    assert!(flash.tick());
    flash.extend(1);
    for _ in 0..3 {
        assert!(flash.active());
        assert!(flash.tick());
    }
    assert!(!flash.active());
    assert!(!flash.tick());
    flash.extend(1);
    flash.extend(3);
    assert!(flash.tick());
    assert!(flash.active());
    flash.clear();
    assert!(!flash.active());
    assert!(!flash.tick());
}
