//! The gameplay suites that drive the runtime's own rules, kept inside the
//! crate.
//!
//! These files were the crate's integration tests (`rust/psiv-runtime/tests/`)
//! until node S6 closed the runtime's mutators: a test that ticks the field
//! with an [`Input`](psiv_core::Input), builds `RoundOrders`, seeds the RNG or
//! acknowledges a scene's dialogue is a test of a *rule*, and a `pub(crate)`
//! rule is invisible to a target outside the crate. Moving them here — next to
//! the code they exercise, like `encounters_elements_tests` and
//! `dialogue/runner_tests` already were — is what let every runtime mutator
//! become crate-private. The game-level tests (a session driven by pads) stay
//! in `rust/psiv-runtime/tests/` and `rust/psiv-campaign/tests/`.

mod boss_battles;
mod boss_talk_repro;
mod camp_abilities;
mod camp_equipment;
mod camp_order;
mod camp_recovery;
mod camp_status;
mod combat_capture;
mod combat_combos;
mod combat_death;
mod combat_enemy_attacks;
mod combat_enemy_effects;
mod combat_enemy_poison;
mod combat_fission;
mod combat_items;
mod combat_recovery;
mod combat_reload;
mod combat_rewards;
mod combat_rimit;
mod combat_route_damage;
mod combat_skills;
mod combat_techniques;
mod data_scenes;
mod data_scenes_modding;
mod dezo_dismounts;
mod dialogue_choice;
mod dialogue_resume;
mod dialogue_schedule;
mod dorin_dialogue;
mod encounters;
mod enemy_dispatch_census;
#[path = "next_arc_fixed_fades.rs"]
mod fixed_fades;
mod golden;
mod new_game;
mod next_arc;
mod next_arc_battles;
mod next_arc_scenes;
mod opening;
mod palette;
mod player_abilities;
mod presentation_order;
mod profound_darkness;
mod progression;
mod retail_boundaries;
mod retained_window;
mod reunion;
pub(crate) mod save;
mod scene_harness;
mod scene_load_fade;
mod talk_repro;
mod variable_fades;
mod visibility;
mod wait_policy;
