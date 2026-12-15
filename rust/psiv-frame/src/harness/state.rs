//! Shared scheduled runtime state dump formatter for [`super::PendingCapture`]
//! (#886).
//!
//! Preserves Godot's exact machine-readable JSON schema, field names, value
//! semantics, and pretty formatting directly from [`Session`],
//! [`PresentationState`], and [`FieldSpriteVisibility`] so Godot and
//! synchronous offscreen hosts emit identical state dumps without depending on
//! host node trees or active GPU upload metadata.

use psiv_data::capture::{Beam, Character, DebugState, Fighter, Palette};
use psiv_runtime::{Runtime, Session};

use crate::presenter::PresentationState;
use crate::sprites::{FieldSpriteVisibility, member_sheet};

/// Counts currently visible field followers from observed [`PresentationState`]
/// and [`FieldSpriteVisibility`].
///
/// Returns `0` while battle presentation owns the stage; otherwise counts
/// observed follower slots (`1..presenter.animation().members().len()`) whose
/// party sheet exists in the pack and whose slot is visible under
/// [`FieldSpriteVisibility::resolve`] (respecting vehicle mount, cutscene
/// sprite suppression, and per-character visibility hides).
#[must_use]
pub fn visible_follower_count(runtime: &Runtime, presenter: &PresentationState) -> usize {
    if presenter.battle_active() {
        return 0;
    }
    let visibility = FieldSpriteVisibility::resolve(runtime, Some(presenter.visuals()));
    let count = presenter.animation().members().len().saturating_sub(1);
    (0..count)
        .filter(|&idx| visibility.follower(idx, member_sheet(runtime, idx + 1).is_some()))
        .count()
}

/// Captures the last observed gameplay state immediately before
/// [`super::PendingCapture::tick`]. Title captures have no gameplay state.
/// The field leader comes from the observation, since a battle fixture can
/// seat a different party without updating the field.
#[must_use]
pub fn format_debug_state(
    session: &Session,
    presenter: &PresentationState,
    tick: u64,
) -> Option<String> {
    if presenter.tick().checked_add(1) != Some(tick) {
        return None;
    }
    let mut report = observed_debug_state(session, presenter)?;
    report.tick = tick;
    let mut json = serde_json::to_string_pretty(&report).expect("fixed-key state is serializable");
    json.push('\n');
    Some(json)
}

/// State after the last observed simulation step. A controller checkpoint
/// records this tick directly. A scheduled screenshot labels the same state
/// with the following tick, before its input is applied.
#[must_use]
pub fn observed_debug_state(
    session: &Session,
    presenter: &PresentationState,
) -> Option<DebugState> {
    if session.title().is_some() || presenter.validate_capture(session).is_err() {
        return None;
    }
    let runtime = session.runtime();
    let state = runtime.game().snapshot();
    Some(DebugState {
        tick: presenter.tick(),
        main_frame_count: session.main_frame_count(),
        map: runtime.map_id().0,
        cell: [runtime.state().cell().x, runtime.state().cell().y],
        scene_active: runtime.scene_active(),
        cram: Palette {
            live: runtime.cram().live,
            revision: runtime.cram().revision,
            words: runtime.cram().words,
            missing: runtime.cram().missing.clone(),
        },
        leader_sheet: presenter.animation().leader_sheet(),
        beam_draws: runtime
            .bespoke_actors()
            .iter()
            .filter_map(|actor| {
                actor.beam_draw().map(|(visible, age)| Beam {
                    index: actor.npc_index(),
                    visible,
                    age,
                })
            })
            .collect(),
        visible_followers: visible_follower_count(runtime, presenter),
        characters: state
            .characters
            .iter()
            .enumerate()
            .filter_map(|(id, stats)| {
                stats.as_ref().map(|stats| Character {
                    id,
                    hp: stats.curr_hp,
                    tp: stats.curr_tp,
                    status: stats.status,
                    skill_uses: stats.curr_skill_uses,
                })
            })
            .collect(),
        battle: runtime.battle_roster().map(|roster| {
            roster
                .iter()
                .map(|fighter| Fighter {
                    id: fighter.id.get(),
                    name: fighter.name.clone(),
                    active: fighter.active,
                    hp: fighter.stats.curr_hp,
                    tp: fighter.stats.curr_tp,
                    status: fighter.stats.status,
                    attack: fighter.stats.attack.battle,
                    agility: fighter.stats.agility.battle,
                    dexterity: fighter.stats.dexterity.battle,
                    skills: fighter.stats.skills,
                    skill_uses: fighter.stats.curr_skill_uses,
                    max_skill_uses: fighter.stats.max_skill_uses,
                })
                .collect()
        }),
        money: state.money,
        inventory: *runtime.game().inventory().slots(),
        party: state.party,
        event_flags: state.event_flags,
        town_flags: state.town_flags,
    })
}
