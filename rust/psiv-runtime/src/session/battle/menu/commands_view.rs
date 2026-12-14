//! What the per-character command window draws: the strip, a list page or
//! the opening box, built from [`CommandsMenu`]'s state. Split from
//! `commands.rs`, which keeps the window's rules and input.

use super::*;

impl CommandsMenu {
    /// What the window draws and what the native input drivers probe.
    pub(crate) fn view(&self) -> CommandMenuView {
        let fighter = self.actor_fighter();
        let known = self.known_lists();
        let rows = self.rows_with(&known);
        let targets = match self.page {
            MenuPage::Targets(action) => self.targets(action),
            _ => Vec::new(),
        };
        let growing = self.box_width().and_then(|(width, full_width)| {
            Some(GrowingWindow {
                window: self.page,
                slot: self.comd_slot()?,
                width,
                full_width,
            })
        });
        let strip_growing = growing.is_some() && self.page == MenuPage::Actions;
        CommandMenuView {
            growing,
            settling: self.growing(),
            strip: self.strip_view(&known).filter(|_| !strip_growing),
            list: self.list_view(&known, &rows).filter(|_| growing.is_none()),
            title: self.title(),
            page: self.page,
            rows: rows
                .into_iter()
                .map(|(label, enabled)| MenuRow { label, enabled })
                .collect(),
            cursor: self.cursor,
            actor: fighter.map(|f| f.id.get()),
            character: fighter.and_then(|f| f.character),
            party: self.party_status(),
            enemies: self.alive_enemies(),
            techniques: known
                .techniques
                .iter()
                .map(|id| {
                    let tech = self.technique(*id);
                    TechniqueEntry {
                        id: *id,
                        name: tech.name.clone(),
                        cost: tech.cost,
                        available: fighter
                            .is_some_and(|f| CommandsMenu::technique_enabled(&f.stats, tech)),
                    }
                })
                .collect(),
            skills: known
                .skills
                .iter()
                .map(|(slot, id)| {
                    let skill = self.skill(*id);
                    let remaining = fighter.map_or(0, |f| f.stats.curr_skill_uses[*slot]);
                    SkillEntry {
                        id: *id,
                        name: skill.name.clone(),
                        remaining,
                        available: fighter.is_some_and(|f| {
                            CommandsMenu::skill_enabled(
                                &f.stats,
                                *slot,
                                skill,
                                self.armed_fighters.contains(&f.id),
                            )
                        }),
                    }
                })
                .collect(),
            targets: targets.iter().map(FighterId::get).collect(),
        }
    }

    /// Zero-allocation identity check against a previously produced
    /// [`CommandMenuView`].
    pub(crate) fn matches_view(&self, view: &CommandMenuView) -> bool {
        let growing = self.box_width().and_then(|(width, full_width)| {
            Some(GrowingWindow {
                window: self.page,
                slot: self.comd_slot()?,
                width,
                full_width,
            })
        });
        let strip_growing = growing.is_some() && self.page == MenuPage::Actions;
        let strip_page = matches!(
            self.page,
            MenuPage::Actions | MenuPage::Techniques | MenuPage::Skills | MenuPage::Items
        );
        let strip_matches = match view.strip {
            Some(strip) => {
                !strip_growing
                    && strip_page
                    && self.comd_slot() == Some(strip.slot)
                    && strip.cursor == self.cursor.min(4) as u8
                    && strip.age == self.age
            }
            None => strip_growing || !strip_page || self.comd_slot().is_none(),
        };
        let list_page = matches!(
            self.page,
            MenuPage::Techniques | MenuPage::Skills | MenuPage::Items
        );
        let fighter = self.actor_fighter();
        let list_matches = match &view.list {
            Some(list) => {
                growing.is_none()
                    && list_page
                    && fighter.is_some()
                    && self.comd_slot() == Some(list.slot)
                    && list.window == self.page
                    && list.page == self.cursor / PAGE_ROWS
                    && list.cursor == (self.cursor % PAGE_ROWS) as u8
            }
            None => {
                growing.is_some() || !list_page || fighter.is_none() || self.comd_slot().is_none()
            }
        };
        view.growing == growing
            && view.settling == self.growing()
            && view.page == self.page
            && view.cursor == self.cursor
            && view.actor == fighter.map(|f| f.id.get())
            && strip_matches
            && list_matches
    }

    /// The window title: the actor and what they are choosing.
    fn title(&self) -> String {
        self.actor_fighter()
            .map(|f| match self.page {
                MenuPage::Targets(TargetKind::Technique(id)) => {
                    format!("{}: {}", f.name, self.technique(id).name)
                }
                MenuPage::Targets(TargetKind::Skill(id)) => {
                    format!("{}: {}", f.name, self.skill(id).name)
                }
                MenuPage::Targets(TargetKind::Item { item, .. }) => {
                    format!("{}: {}", f.name, self.item(item).name)
                }
                MenuPage::Targets(TargetKind::Attack) => format!("{}: ATTACK", f.name),
                _ => format!("{}  TP {}", f.name, f.stats.curr_tp),
            })
            .unwrap_or_else(|| "NO ORDERS".into())
    }

    /// The rows the window draws, with their enabled state.
    pub(super) fn rows(&self) -> Vec<(String, bool)> {
        self.rows_with(&self.known_lists())
    }

    fn rows_with(&self, known: &Known) -> Vec<(String, bool)> {
        match self.page {
            MenuPage::Actions => vec![
                ("ATTACK".into(), true),
                ("TECH".into(), !known.techniques.is_empty()),
                ("SKILL".into(), !known.skills.is_empty()),
                ("ITEM".into(), !known.items.is_empty()),
                ("DEFEND".into(), true),
            ],
            MenuPage::Techniques => known
                .techniques
                .iter()
                .map(|id| {
                    let tech = self.technique(*id);
                    let enabled = self
                        .actor_fighter()
                        .is_some_and(|f| CommandsMenu::technique_enabled(&f.stats, tech));
                    (
                        format!(
                            "{} {:>2}{}",
                            tech.name,
                            tech.cost,
                            if tech.supported() { "" } else { " --" }
                        ),
                        enabled,
                    )
                })
                .collect(),
            MenuPage::Skills => known
                .skills
                .iter()
                .map(|(slot, id)| {
                    let skill = self.skill(*id);
                    let actor = self.actor_id().expect("skill owner");
                    let stats = &self.roster.get(actor).expect("present").stats;
                    (
                        format!(
                            "{} {} OF {}",
                            skill.name, stats.curr_skill_uses[*slot], stats.max_skill_uses[*slot]
                        ),
                        CommandsMenu::skill_enabled(
                            stats,
                            *slot,
                            skill,
                            self.armed_fighters.contains(&actor),
                        ),
                    )
                })
                .collect(),
            MenuPage::Items => known
                .items
                .iter()
                .map(|(source, id)| {
                    let item = self.item(*id);
                    (
                        item.name.clone(),
                        CommandsMenu::item_enabled(item) && !self.reserved(*source),
                    )
                })
                .collect(),
            MenuPage::Targets(action) => self
                .targets(action)
                .iter()
                .map(|id| {
                    let f = self.roster.get(*id).expect("listed");
                    (
                        if id.side() == Side::Enemy {
                            format!("{} {}", f.name, id.get() - 5)
                        } else {
                            f.name.clone()
                        },
                        true,
                    )
                })
                .collect(),
        }
    }

    /// The acting fighter's slot minus one: `Battle_Total_Comd_Input`.
    fn comd_slot(&self) -> Option<u8> {
        self.actor_id().map(|id| id.get() - 1)
    }

    /// The strip stays on the plane under the list windows: `Battle_TechCommand`
    /// and its twins only open a window over it (`ps4.asm:2326`).
    fn strip_view(&self, known: &Known) -> Option<StripView> {
        if !matches!(
            self.page,
            MenuPage::Actions | MenuPage::Techniques | MenuPage::Skills | MenuPage::Items
        ) {
            return None;
        }
        let actor = self.actor_id()?;
        Some(StripView {
            slot: self.comd_slot()?,
            present: [
                self.armed_fighters.contains(&actor),
                !known.techniques.is_empty(),
                !known.skills.is_empty(),
                !known.items.is_empty(),
                true,
            ],
            cursor: self.cursor.min(4) as u8,
            age: self.age,
        })
    }

    fn list_view(&self, known: &Known, rows: &[(String, bool)]) -> Option<ListView> {
        if !matches!(
            self.page,
            MenuPage::Techniques | MenuPage::Skills | MenuPage::Items
        ) {
            return None;
        }
        let fighter = self.actor_fighter()?;
        let base = self.cursor / PAGE_ROWS * PAGE_ROWS;
        let entries = (base..rows.len().min(base + PAGE_ROWS))
            .map(|row| match self.page {
                MenuPage::Techniques => {
                    let tech = self.technique(known.techniques[row]);
                    ListEntry {
                        name: tech.name.clone(),
                        value: Some(tech.cost),
                        enabled: rows[row].1,
                    }
                }
                MenuPage::Skills => {
                    let (slot, id) = known.skills[row];
                    ListEntry {
                        name: self.skill(id).name.clone(),
                        value: Some(fighter.stats.curr_skill_uses[slot]),
                        enabled: rows[row].1,
                    }
                }
                _ => {
                    let (_, id) = known.items[row];
                    ListEntry {
                        name: self.item(id).name.clone(),
                        value: None,
                        enabled: rows[row].1,
                    }
                }
            })
            .collect();
        Some(ListView {
            window: self.page,
            slot: self.comd_slot()?,
            page: base / PAGE_ROWS,
            entries,
            cursor: (self.cursor % PAGE_ROWS) as u8,
            more_before: base > 0,
            more_after: rows.len() > base + PAGE_ROWS,
        })
    }

    fn party_status(&self) -> Vec<PartyStatus> {
        self.roster
            .side(Side::Party)
            .map(|f| PartyStatus {
                fighter: f.id.get(),
                name: std::sync::Arc::from(f.name.as_str()),
                hp: f.stats.curr_hp,
                max_hp: f.stats.max_hp,
                tp: f.stats.curr_tp,
                status: f.stats.status,
            })
            .collect()
    }

    fn alive_enemies(&self) -> Vec<u8> {
        self.roster
            .living(Side::Enemy)
            .map(|f| f.id.get())
            .collect()
    }
}
