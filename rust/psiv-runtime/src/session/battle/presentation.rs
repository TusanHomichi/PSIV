//! The battle mode's view: what the frame shows, and the names it says.
//!
//! Split out of `mod.rs` with the S3 node so the loop's own file stays about
//! the loop. Everything here reads state the mode already decided.

use std::sync::Arc;

use psiv_core::battle::{BattleEvent, FighterId, Side};

use crate::Runtime;

use super::view::{
    BattleBeat, BattleView, BeatView, DamageView, EnemyStatus, MenuView, PartyStatus,
};
use super::{BattleMode, Window};

impl BattleMode {
    /// Seats the narration names, the party strip and the enemy list from the
    /// battle the runtime started.
    pub(super) fn seat(&mut self, runtime: &Runtime) {
        let party = runtime.battle_party();
        self.party.reserve(party.len());
        for (index, member) in party.into_iter().enumerate() {
            let fighter = index as u8 + 1;
            let shared_name: Arc<str> = Arc::from(member.name.as_str());
            self.character_names
                .insert(member.character, member.name.clone());
            self.names.insert(fighter, member.name);
            if member.stats.is_android() {
                self.party_androids.insert(fighter);
            }
            self.party.push(PartyStatus {
                fighter,
                name: shared_name,
                hp: member.stats.curr_hp,
                max_hp: member.stats.max_hp,
                tp: member.stats.curr_tp,
                status: member.stats.status,
            });
        }
        let Some(roster) = runtime.battle_roster() else {
            return;
        };
        for fighter in roster.side(Side::Enemy) {
            let name_str = runtime
                .battle_enemy_name(fighter.stats.enemy_id)
                .unwrap_or(fighter.name.as_str());
            let shared_name: Arc<str> = Arc::from(name_str);
            self.names.insert(fighter.id.get(), name_str.to_owned());
            // Enemy fighter ids are not character ids: `LearnedAbility` and
            // `LevelUp` name a character, and a name inserted here would
            // shadow that character's own name for those pages.
            self.enemies.push(EnemyStatus {
                fighter: fighter.id.get(),
                name: shared_name,
                visible: true,
                enemy_id: fighter.stats.enemy_id,
                position: None,
            });
        }
    }

    /// Runs the pane routine over the party strip and keeps what it decided.
    pub(super) fn refresh_panes(&mut self) {
        super::panes::refresh(&mut self.command_bytes, &self.party, &mut self.panes);
    }

    /// The party strip follows the beats, not the round: the engine resolves a
    /// whole round at once, while the strip shows what the player has watched
    /// so far. This is the shell's own `update_live_party_hp`, moved.
    pub(super) fn update_live_party(&mut self, event: &BattleEvent) {
        let (target, hp, tp) = match event {
            BattleEvent::TpRestored {
                target,
                remaining_tp,
                ..
            } => (*target, None, Some(*remaining_tp)),
            BattleEvent::Resolved {
                target,
                remaining_hp,
                ..
            }
            | BattleEvent::Healed {
                target,
                remaining_hp,
                ..
            } => (*target, Some(*remaining_hp), None),
            BattleEvent::Revived {
                target,
                remaining_hp,
                ..
            } => {
                if target.side() == Side::Party
                    && let Some(member) = self.party.iter_mut().find(|m| m.fighter == target.get())
                {
                    member.hp = *remaining_hp;
                    member.status &= !(psiv_core::battle::status::DEAD
                        | psiv_core::battle::status::ANDROID_DEAD);
                }
                return;
            }
            BattleEvent::Died { fighter } => {
                if fighter.side() == Side::Party {
                    let death = if self.party_androids.contains(&fighter.get()) {
                        psiv_core::battle::status::ANDROID_DEAD
                    } else {
                        psiv_core::battle::status::DEAD
                    };
                    if let Some(member) = self.party.iter_mut().find(|m| m.fighter == fighter.get())
                    {
                        member.hp = 0;
                        // `Character_Dead` ($84DE): keep seal, clear other ailments,
                        // and distinguish android shutdown from human death.
                        member.status =
                            (member.status & psiv_core::battle::status::TECH_SEALED) | death;
                    }
                }
                return;
            }
            BattleEvent::TechniqueUsed {
                actor,
                remaining_tp,
                ..
            } => (*actor, None, Some(*remaining_tp)),
            BattleEvent::ComboUsed { tp_after, .. } => {
                for &(actor, remaining_tp) in tp_after {
                    if actor.side() == Side::Party
                        && let Some(member) =
                            self.party.iter_mut().find(|m| m.fighter == actor.get())
                    {
                        member.tp = remaining_tp;
                    }
                }
                return;
            }
            BattleEvent::StatusInflicted { target, status, .. } => {
                self.update_live_status(*target, |word| {
                    // `AbilityEffect_Paralyze` clears the sleep bit it finds.
                    let kept = if *status == psiv_core::battle::status::PARALYZED {
                        word & !psiv_core::battle::status::ASLEEP
                    } else {
                        word
                    };
                    kept | *status
                });
                return;
            }
            BattleEvent::FellAsleep { target, .. } => {
                self.update_live_status(*target, |word| word | psiv_core::battle::status::ASLEEP);
                return;
            }
            BattleEvent::WokeUp { fighter } => {
                self.update_live_status(*fighter, |word| {
                    word & !(psiv_core::battle::status::ASLEEP
                        | psiv_core::battle::status::ASLEEP_2)
                });
                return;
            }
            BattleEvent::StatusRestored {
                target, removed, ..
            } => {
                self.update_live_status(*target, |word| word & !*removed);
                return;
            }
            _ => return,
        };
        if target.side() != Side::Party {
            return;
        }
        if let Some(member) = self.party.iter_mut().find(|m| m.fighter == target.get()) {
            if let Some(hp) = hp {
                member.hp = hp;
            }
            if let Some(tp) = tp {
                member.tp = tp;
            }
        }
    }

    /// The strip's retail status word follows the beats like its HP does, so a
    /// sleeping, paralyzed or sealed member shows the status the battle has
    /// reached and not the one it opened with.
    fn update_live_status(&mut self, target: FighterId, change: impl FnOnce(u8) -> u8) {
        if target.side() != Side::Party {
            return;
        }
        if let Some(member) = self.party.iter_mut().find(|m| m.fighter == target.get()) {
            member.status = change(member.status);
        }
    }

    /// Whether every party pane is down, which is the defeat that holds the
    /// last page instead of dwelling on it.
    pub(super) fn party_defeated(&self) -> bool {
        !self.party.is_empty() && self.party.iter().all(|member| member.hp == 0)
    }

    /// What this frame draws.
    pub(super) fn view(&mut self, runtime: &Runtime, close_ready: bool) -> BattleView {
        let menu = if let Some(opening) = self.opening {
            opening.options_width().map(|width| MenuView::Top {
                cursor: self.cursor,
                width: Some(width),
                full_width: super::menu::top_width(runtime.vehicle_active()),
            })
        } else if self.command_open {
            Some(match self.window.as_ref() {
                Some(Window::Commands(commands)) => MenuView::Commands(Box::new(commands.view())),
                Some(Window::Macros(macros)) => macros.view(),
                Some(Window::VehicleSkills(skills)) => skills.view(runtime),
                None => {
                    let full_width = super::menu::top_width(runtime.vehicle_active());
                    MenuView::Top {
                        cursor: self.cursor,
                        width: self
                            .top_phase
                            .as_ref()
                            .and_then(|phase| phase.box_width(full_width)),
                        full_width,
                    }
                }
            })
        } else {
            None
        };
        let current = self.current.map(|active| BeatView {
            beat: active.beat,
            remaining: active.remaining,
            total: active.total,
            waits_for_confirm: active.waits_for_confirm,
        });
        let poses = match current.as_ref().map(|beat| beat.beat) {
            Some(BattleBeat::Attack(actor)) => vec![actor],
            _ => Vec::new(),
        };
        let damage = match current.as_ref().map(|beat| beat.beat) {
            Some(BattleBeat::Damage {
                target,
                amount: Some(amount),
                ..
            }) => Some(DamageView { target, amount }),
            _ => None,
        };
        BattleView {
            opening_name_width: self.opening.map(super::opening::Opening::name_width),
            opening_first_upload: self
                .opening
                .is_some_and(super::opening::Opening::first_upload),
            opening_transient_width: self
                .opening
                .and_then(super::opening::Opening::transient_width),
            menu,
            ready: self.command_open,
            finishing: self.is_ending(),
            cursor: self.cursor,
            message: if self
                .opening
                .and_then(super::opening::Opening::transient_width)
                == Some(18)
            {
                "Surprise Attack!".into()
            } else {
                self.message.clone()
            },
            message_kind: self.message_kind,
            reward_each: self.reward_each,
            reward_meseta: self.reward_meseta,
            damage,
            party: self.party.clone(),
            // The machine is the one fighter of a mounted battle.
            vehicle_hp: runtime
                .vehicle_active()
                .then(|| self.party.first().map(|machine| machine.hp))
                .flatten(),
            panes: self.panes.clone(),
            shown: match self.window.as_ref() {
                _ if self
                    .opening
                    .is_some_and(|opening| opening.name_width() == 0) =>
                {
                    Some(Vec::new())
                }
                Some(Window::Commands(commands)) if self.command_open => {
                    commands.actor().map(|actor| vec![actor.get()])
                }
                _ => self.acted.clone(),
            },
            // A list drawn whole this frame has not run its cursor routine:
            // its selected row is blue until the next frame decides it.
            cursor_red: self.blink.red
                && !matches!(
                    self.window.as_ref(),
                    Some(Window::Commands(commands)) if !commands.list_cursor_shown()
                ),
            enemies: self.enemies.clone(),
            poses,
            current,
            transient: self.transient,
            sounds: std::mem::take(&mut self.sounds),
            animations: std::mem::take(&mut self.animations),
            attacks: self.attacks.views().to_vec(),
            fusion: match (self.fusion, self.current) {
                (Some(fusion), Some(active)) => {
                    fusion.pieces(u32::from(active.total - active.remaining))
                }
                _ => Vec::new(),
            },
            close_ready,
        }
    }

    /// Zero-allocation identity check verifying that `view` matches this
    /// active battle mode's current presentation state.
    pub(crate) fn matches_view(&self, runtime: &Runtime, view: &BattleView) -> bool {
        if view.close_ready {
            return false;
        }
        let expected_current = self.current.map(|active| BeatView {
            beat: active.beat,
            remaining: active.remaining,
            total: active.total,
            waits_for_confirm: active.waits_for_confirm,
        });
        let expected_damage = match expected_current.as_ref().map(|beat| beat.beat) {
            Some(BattleBeat::Damage {
                target,
                amount: Some(amount),
                ..
            }) => Some(DamageView { target, amount }),
            _ => None,
        };
        let poses_match = match expected_current.as_ref().map(|beat| beat.beat) {
            Some(BattleBeat::Attack(actor)) => view.poses.as_slice() == [actor],
            _ => view.poses.is_empty(),
        };
        let expected_transient_width = self
            .opening
            .and_then(super::opening::Opening::transient_width);
        let expected_message = if expected_transient_width == Some(18) {
            "Surprise Attack!"
        } else {
            self.message.as_str()
        };
        let expected_vehicle_hp = runtime
            .vehicle_active()
            .then(|| self.party.first().map(|machine| machine.hp))
            .flatten();
        let expected_cursor_red = self.blink.red
            && !matches!(
                self.window.as_ref(),
                Some(Window::Commands(commands)) if !commands.list_cursor_shown()
            );
        let shown_matches = match self.window.as_ref() {
            _ if self
                .opening
                .is_some_and(|opening| opening.name_width() == 0) =>
            {
                view.shown.as_deref() == Some(&[][..])
            }
            Some(Window::Commands(commands)) if self.command_open => match commands.actor() {
                Some(actor) => view.shown.as_deref() == Some(&[actor.get()][..]),
                None => view.shown.is_none(),
            },
            _ => view.shown == self.acted,
        };
        let menu_matches = if let Some(opening) = self.opening {
            match (opening.options_width(), view.menu.as_ref()) {
                (
                    Some(expected_width),
                    Some(MenuView::Top {
                        cursor,
                        width,
                        full_width,
                    }),
                ) => {
                    *cursor == self.cursor
                        && *width == Some(expected_width)
                        && *full_width == super::menu::top_width(runtime.vehicle_active())
                }
                (None, None) => true,
                _ => false,
            }
        } else if self.command_open {
            match (self.window.as_ref(), view.menu.as_ref()) {
                (Some(Window::Commands(commands)), Some(MenuView::Commands(menu_view))) => {
                    commands.matches_view(menu_view)
                }
                (Some(Window::Macros(macros)), Some(MenuView::Macros { cursor, slots })) => {
                    macros.matches_view(*cursor, slots)
                }
                (
                    Some(Window::VehicleSkills(skills)),
                    Some(MenuView::VehicleSkills {
                        cursor,
                        visited,
                        slots,
                    }),
                ) => skills.matches_view(*cursor, *visited, slots),
                (
                    None,
                    Some(MenuView::Top {
                        cursor,
                        width,
                        full_width,
                    }),
                ) => {
                    let expected_full = super::menu::top_width(runtime.vehicle_active());
                    let expected_width = self
                        .top_phase
                        .as_ref()
                        .and_then(|phase| phase.box_width(expected_full));
                    *cursor == self.cursor
                        && *width == expected_width
                        && *full_width == expected_full
                }
                _ => false,
            }
        } else {
            view.menu.is_none()
        };
        let fusion_matches = match (self.fusion, self.current) {
            (Some(fusion), Some(active)) => {
                view.fusion == fusion.pieces(u32::from(active.total - active.remaining))
            }
            _ => view.fusion.is_empty(),
        };
        view.opening_name_width == self.opening.map(super::opening::Opening::name_width)
            && view.opening_first_upload
                == self
                    .opening
                    .is_some_and(super::opening::Opening::first_upload)
            && view.opening_transient_width == expected_transient_width
            && menu_matches
            && view.ready == self.command_open
            && view.finishing == self.is_ending()
            && view.cursor == self.cursor
            && view.message.as_str() == expected_message
            && view.message_kind == self.message_kind
            && view.reward_each == self.reward_each
            && view.reward_meseta == self.reward_meseta
            && view.damage == expected_damage
            && view.party == self.party
            && view.vehicle_hp == expected_vehicle_hp
            && view.panes == self.panes
            && shown_matches
            && view.cursor_red == expected_cursor_red
            && view.enemies == self.enemies
            && poses_match
            && view.current == expected_current
            && view.transient == self.transient
            && view.attacks.as_slice() == self.attacks.views()
            && fusion_matches
    }
}
