//! The battle mode's view: what the frame shows, and the names it says.
//!
//! Split out of `mod.rs` with the S3 node so the loop's own file stays about
//! the loop. Everything here reads state the mode already decided.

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
        for (index, member) in runtime.battle_party().into_iter().enumerate() {
            let fighter = index as u8 + 1;
            self.names.insert(fighter, member.name.clone());
            self.character_names
                .insert(member.character, member.name.clone());
            if member.stats.is_android() {
                self.party_androids.insert(fighter);
            }
            self.party.push(PartyStatus {
                fighter,
                name: member.name.clone(),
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
            let name = self
                .enemy_name(runtime, fighter.stats.enemy_id)
                .unwrap_or_else(|| fighter.name.clone());
            self.names.insert(fighter.id.get(), name.clone());
            // Enemy fighter ids are not character ids: `LearnedAbility` and
            // `LevelUp` name a character, and a name inserted here would
            // shadow that character's own name for those pages.
            self.enemies.push(EnemyStatus {
                fighter: fighter.id.get(),
                name,
                visible: true,
                enemy_id: fighter.stats.enemy_id,
                position: None,
            });
        }
    }

    fn enemy_name(&self, runtime: &Runtime, enemy_id: u16) -> Option<String> {
        runtime
            .battle_enemy_name(enemy_id)
            .map(std::string::ToString::to_string)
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
    pub(super) fn view(&self, runtime: &Runtime, close_ready: bool) -> BattleView {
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
            finishing: self.finish_outcome.is_some() || self.finish_request.is_some(),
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
            sounds: self.sounds.clone(),
            animations: self.animations.clone(),
            attacks: self.attacks.views().to_vec(),
            fusion: match (self.fusion, self.current) {
                (Some(fusion), Some(active)) => {
                    fusion.pieces(u32::from(active.total - active.remaining))
                }
                _ => Vec::new(),
            },
            close_ready,
            fault: self.fault.clone(),
        }
    }
}
