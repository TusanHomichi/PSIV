//! Battle command and enemy diagnostics for native input drivers.

use crate::battle::stage::{Effect, EnemyDraw, Stage};
use crate::presenter::PresentationState;
use psiv_runtime::{CommandMenuView, MenuView, PartyStatus, Session};
use serde_json::{Value, json};

/// Describe the visible stage at a completed tick. A static fixture can
/// own a stage without a live battle roster. A host that has no retained
/// stage children supplies `None` for that diagnostic.
#[must_use]
pub fn observed_battle_menu(
    session: &Session,
    presenter: &PresentationState,
    stage_children: Option<i32>,
) -> Option<Value> {
    (presenter.is_synced_with(session) && presenter.battle_active())
        .then(|| stage_json(presenter.stage(), stage_children))
}

fn stage_json(stage: &Stage, stage_children: Option<i32>) -> Value {
    let view = stage.view();
    let message = view.map(|view| view.message.as_str()).unwrap_or("");
    let finishing = view.is_some_and(|view| view.finishing);
    let ready = view.is_some_and(|view| view.ready);
    let cursor = view.map_or(0, |view| view.cursor);
    let menu = view.and_then(|view| view.menu.as_ref()).and_then(menu_json);
    json!({
        "ready": ready,
        "finishing": finishing,
        "message": message,
        "cursor": cursor,
        "menu": menu,
        "enemies": stage.enemies()
            .map(|enemy| enemy_json(enemy, stage_children))
            .collect::<Vec<_>>(),
    })
}

fn enemy_json(enemy: EnemyDraw, stage_children: Option<i32>) -> Value {
    let (attack, tint) = match enemy.effect {
        Some(Effect::Sheet) => (Some("sheet"), [255; 4]),
        Some(Effect::Flash(tint)) => (Some("flash"), tint),
        None => (None, [255; 4]),
    };
    json!({
        "fighter": enemy.fighter.get(),
        "enemy_id": enemy.enemy_id,
        "attack": attack,
        "attack_elapsed": enemy.elapsed,
        "tint": tint,
        "children": stage_children,
    })
}

fn menu_json(menu: &MenuView) -> Option<Value> {
    match menu {
        MenuView::Top { .. } | MenuView::Macros { .. } | MenuView::VehicleSkills { .. } => None,
        MenuView::Commands(commands) => Some(commands_json(commands)),
    }
}

fn commands_json(view: &CommandMenuView) -> Value {
    json!({
        "title": view.title,
        "rows": view.rows.iter().map(|row| json!([row.label, row.enabled])).collect::<Vec<_>>(),
        "cursor": view.cursor,
        "page": format!("{:?}", view.page),
        "actor": view.actor,
        "character": view.character,
        "party": party_json(&view.party),
        "enemies": view.enemies,
        "techniques": view.techniques.iter().map(|technique| json!({
            "id": technique.id, "name": technique.name, "cost": technique.cost,
            "available": technique.available,
        })).collect::<Vec<_>>(),
        "skills": view.skills.iter().map(|skill| json!({
            "id": skill.id, "name": skill.name, "remaining": skill.remaining,
            "available": skill.available,
        })).collect::<Vec<_>>(),
        "targets": view.targets,
    })
}

fn party_json(party: &[PartyStatus]) -> Vec<Value> {
    party
        .iter()
        .map(|member| {
            json!({
                "id": member.fighter, "name": member.name.as_ref(), "hp": member.hp,
                "max_hp": member.max_hp, "tp": member.tp, "status": member.status,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use psiv_core::battle::FighterId;
    use psiv_runtime::{MenuPage, MenuRow, SkillEntry, TargetKind, TechniqueEntry};

    #[test]
    fn effects_and_host_child_counts_are_independent() {
        for (effect, name, tint, elapsed) in [
            (None, None, [255; 4], None),
            (Some(Effect::Sheet), Some("sheet"), [255; 4], Some(0)),
            (
                Some(Effect::Flash([10, 90, 23, 70])),
                Some("flash"),
                [10, 90, 23, 70],
                Some(19),
            ),
        ] {
            for children in [None, Some(0), Some(3)] {
                let draw = EnemyDraw {
                    fighter: FighterId::new(6).unwrap(),
                    enemy_id: 0x144,
                    visible: true,
                    effect,
                    elapsed,
                };
                assert_eq!(
                    enemy_json(draw, children),
                    json!({
                        "fighter": 6, "enemy_id": 0x144, "attack": name, "attack_elapsed": elapsed,
                        "tint": tint, "children": children,
                    })
                );
            }
        }
    }

    #[test]
    fn command_probe_preserves_actor_targets_resources_and_disabled_rows() {
        assert!(
            menu_json(&MenuView::Top {
                cursor: 1,
                width: None,
                full_width: 8
            })
            .is_none()
        );
        let menu = MenuView::Commands(Box::new(CommandMenuView {
            growing: None,
            settling: false,
            strip: None,
            list: None,
            title: "Choose".into(),
            page: MenuPage::Targets(TargetKind::Technique(17)),
            rows: vec![
                MenuRow {
                    label: "One".into(),
                    enabled: false,
                },
                MenuRow {
                    label: "Two".into(),
                    enabled: true,
                },
            ],
            cursor: 1,
            actor: Some(3),
            character: Some(8),
            party: vec![PartyStatus {
                fighter: 3,
                name: "Scout".into(),
                hp: 77,
                max_hp: 88,
                tp: 23,
                status: 4,
            }],
            enemies: vec![6, 8],
            targets: vec![8, 6],
            techniques: vec![TechniqueEntry {
                id: 17,
                name: "Chill".into(),
                cost: 12,
                available: true,
            }],
            skills: vec![SkillEntry {
                id: 22,
                name: "Guard".into(),
                remaining: 0,
                available: false,
            }],
        }));
        assert_eq!(
            menu_json(&menu).unwrap(),
            json!({
                "title": "Choose", "rows": [["One", false], ["Two", true]], "cursor": 1,
                "page": "Targets(Technique(17))", "actor": 3, "character": 8,
                "party": [{"id": 3, "name": "Scout", "hp": 77, "max_hp": 88, "tp": 23, "status": 4}],
                "enemies": [6, 8], "targets": [8, 6],
                "techniques": [{"id":17,"name":"Chill","cost":12,"available":true}],
                "skills": [{"id":22,"name":"Guard","remaining":0,"available":false}],
            })
        );
    }
}
