//! Runtime and presentation details used by campaign observations.
//!
//! These fields are sampled on request. Scheduled screenshots keep their
//! smaller debug-state format.
#[cfg(test)]
mod tests;

use crate::presenter::PresentationState;
use psiv_runtime::Session;
use serde_json::{Map, Value, json};

/// Attach campaign fields to a host observation at the same completed tick.
/// Refuse an incomplete session or an ambiguous field owner before returning
/// any merged state, even when both producers supplied an identical value.
pub fn campaign_observation(
    session: &Session,
    presenter: &PresentationState,
    mut host: Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    let details = observed_campaign_details(session, presenter)
        .ok_or_else(|| "no observed campaign details".to_owned())?;
    if let Some(field) = details.keys().find(|field| host.contains_key(*field)) {
        return Err(format!("overlapping campaign field {field}"));
    }
    host.extend(details);
    Ok(host)
}

/// The input driver's play-state fields shared by the two hosts. Keep the
/// original field names used by saved route checkpoints and CONTINUE receipts.
/// Rendered text, battle nodes and visible flash are host observations.
#[must_use]
pub fn observed_play_state(
    session: &Session,
    presenter: &PresentationState,
) -> Option<Map<String, Value>> {
    let rt = session.runtime();
    let cram = presenter.cram();
    let Value::Object(state) = json!({
        "tick": presenter.tick(), "map": rt.map_id().0,
        "cell": [rt.state().cell().x, rt.state().cell().y],
        "scene": rt.scene_active(), "money": rt.game().money(),
        "cram": {"live": cram.live(), "revision": cram.revision(), "words": cram.words().to_vec()},
        "leader": presenter.animation().leader_sheet(),
        "followers": super::visible_follower_count(rt, presenter),
        "inventory": rt.game().inventory().slots().as_slice(),
    }) else {
        unreachable!("play state is an object")
    };
    campaign_observation(session, presenter, state).ok()
}

/// Describe a single observed session boundary without progressing it.
///
/// Each host adds these fields to its state report. The host owns its clock
/// label, screenshot and upload diagnostics. In particular, visibility of
/// text in an uploaded texture cannot be inferred from the session alone.
/// Returns `None` if the presenter has no observation for this session and tick.
#[must_use]
pub fn observed_campaign_details(
    session: &Session,
    presenter: &PresentationState,
) -> Option<Map<String, Value>> {
    if !presenter.is_synced_with(session) {
        return None;
    }
    let rt = session.runtime();
    let title = session.title();
    let dialogue_view = rt.dialogue_view();
    let game = rt.game();
    let party = game
        .party_members()
        .into_iter()
        .filter_map(|who| Some((who.0, game.roster().get(who)?)));
    let (resources, status): (Vec<_>, Vec<_>) = party
        .map(|(id, stats)| {
            let resources = json!({
                "id": id, "level": stats.level, "tp": stats.curr_tp, "max_tp": stats.max_tp,
                "techniques": stats.techniques, "skills": stats.skills,
                "skill_uses": stats.curr_skill_uses, "max_skill_uses": stats.max_skill_uses,
            });
            let status = json!({
                "id": id, "hp": stats.curr_hp, "max_hp": stats.max_hp, "status": stats.status,
            });
            (resources, status)
        })
        .unzip();
    let flags = |bank| {
        game.set_flags()
            .filter(|flag| flag.bank == bank)
            .map(|flag| flag.id)
            .collect::<Vec<_>>()
    };
    let temporary_objects = presenter
        .visuals()
        .temporary_draws()
        .iter()
        .filter(|(_, object)| object.frames_left > 0)
        .map(|(slot, object)| {
            json!({
                "slot": slot, "id": object.object_id,
                "elapsed": object.elapsed, "position": object.destination,
            })
        })
        .collect::<Vec<_>>();
    let credits = rt.ending_credits().map(|c| {
        json!({
            "stage": c.stage,
            "text_counter": c.text_counter,
            "row_counter": c.row_counter,
            "fade_control": c.fade_control,
            "cred_text_a": c.cred_text_a,
            "cred_text_b": c.cred_text_b,
            "fg_y": c.fg_y_scroll,
            "bg_y": c.bg_y_scroll,
            "column_scroll": c.column_scroll,
            "revision": c.revision,
        })
    });
    let Value::Object(details) = json!({
        "previous_map": rt.previous_map_id(), "world": rt.world_index(),
        "dungeon_exit": rt.dungeon_exit_index(),
        "stepping": rt.state().is_stepping(),
        "dialogue": rt.dialogue_open(),
        "title": title.is_some(),
        "title_menu": title.map(|view| json!({"phase": format!("{:?}", view.phase), "cursor": view.cursor})),
        "dialogue_choice": dialogue_view.as_ref().filter(|view| view.choice.is_some()).map(|view| json!({
            "ready": view.choice.is_some_and(|choice| choice.ready),
            "cursor": view.choice.map(|choice| choice.cursor),
            "lines": view.lines,
        })),
        "dialogue_page": dialogue_view.as_ref().map(|view| json!({
            "tree": view.tree,
            "lines": view.lines,
            "end": format!("{:?}", view.page_end),
            "ready": view.dismissable,
        })),
        "game_over": rt.game_over(),
        "field_notice": rt.field_notice().map(|notice| format!("{notice:?}")),
        "party_resources": resources,
        "party_status": status,
        "transition": presenter.display().transition().is_some(),
        "camp": session.camp_view().map(camp_debug_menu),
        "shop": session.shop_view().map(shop_debug_menu),
        "job_board": session.job_board_view().map(|view| json!({
            "columns": view.columns,
            "rows": view.rows.iter().map(|row| format!("{:?}", row.colour)).collect::<Vec<_>>(),
        })),
        "destination": session.destination_view().map(|view| json!({
            "phase": format!("{:?}", view.phase),
            "prompt_ready": view.prompt_ready,
            "list_columns": view.list_columns,
            "rows": view.rows,
        })),
        "temporary_objects": temporary_objects,
        "eclipse_torch_objects": rt.eclipse_torch_objects().map(|object| {
            let spawn = object.spawn();
            json!({"slot": spawn.slot, "id": 0x338, "sequence": spawn.sequence as u16,
                "delay": object.duration(), "mapping": object.mapping(), "position": [spawn.x, spawn.y]})
        }).collect::<Vec<_>>(),
        "map_patches": rt.map_effects().patch_blits.len(),
        "chunk_patches": rt.map_effects().chunk_patches,
        "active_npcs": rt.map().npcs().iter().enumerate()
            .filter_map(|(i, npc)| npc.active.then_some(i)).collect::<Vec<_>>(),
        "npc_sheets": presenter.animation().objects().map(|npc| json!({
            "index": npc.index, "sheet": npc.sheet,
        })).collect::<Vec<_>>(),
        "loot": rt.loot_state().map(|loot| format!("{:?}", loot.outcome)),
        "chests": rt.map().chests().iter().map(|chest| json!({
            "flag": chest.flag,
            "claimed": game.chest_is_open(chest),
            "cell": [chest.cell.x, chest.cell.y],
            "open": rt.map().chest_is_open_at_slot(chest.object_slot(rt.map().chest_slot_base())),
        })).collect::<Vec<_>>(),
        "flags": flags(psiv_core::FlagBank::Event),
        "temp_flags": flags(psiv_core::FlagBank::Temp),
        "credits": credits,
    }) else {
        unreachable!("campaign details are an object")
    };
    Some(details)
}

/// Format a live play observation at the current completed tick. Hosts report
/// actual overlay and text-plane visibility and supply their stage diagnostics.
/// A missing battle report on an active stage is an incomplete observation.
#[must_use]
pub fn play_observation(
    session: &Session,
    presenter: &PresentationState,
    poison_flash: bool,
    text_plane_visible: bool,
    battle: Option<Value>,
) -> Option<Value> {
    if presenter.battle_active() != battle.is_some() {
        return None;
    }
    let mut state = observed_play_state(session, presenter)?;
    let Value::Object(host) = json!({
        "poison_flash": poison_flash,
        "battle": battle.unwrap_or(Value::Null),
        "text_plane_visible": text_plane_visible,
    }) else {
        unreachable!("play probe host state is an object")
    };
    if host.keys().any(|field| state.contains_key(field)) {
        return None;
    }
    state.extend(host);
    Some(Value::Object(state))
}

fn camp_debug_menu(view: &psiv_runtime::CampView) -> Value {
    use psiv_runtime::CampPage;
    // The full-bag prompts draw a separate YES/NO cursor, initially NO.
    let target = match view.page {
        CampPage::LootDiscardConfirm | CampPage::LootReturnConfirm => view.confirm_selection,
        _ => view.target_selection,
    };
    json!({
        "mode": format!("{:?}", view.page), "root": view.root_selection,
        "state": view.state_selection, "save": view.save_selection,
        "item": view.item_selection, "target": target,
        "caster": view.ability_character_selection, "ability": view.ability_selection,
        "town": view.travel_selection,
        "status_selection": view.status_selection,
        "order_cursor": view.order_draft.cursor,
        "order_remaining": view.order_draft.remaining,
        "order_chosen": view.order_draft.chosen,
        "equipment_character": view.equipment_character_selection,
        "equipment_slot": view.equipment_slot_selection,
        "equipment_item": view.equipment_item_selection,
        "equipment_hand": view.equipment_hand_selection,
        "equipment_options": view.equipment_options.iter().map(|item| json!({
            "id": item.id, "slot": item.slot, "name": item.name,
        })).collect::<Vec<_>>(),
        "towns": view.travel_towns.iter().map(|town| json!({
            "index": town.index, "name": town.name,
        })).collect::<Vec<_>>(),
        "abilities": view.ability_options.iter().map(|a| json!({
            "id": a.id, "name": a.name, "cost": a.cost, "remaining": a.remaining,
        })).collect::<Vec<_>>(),
        "party": view.snapshot.party.iter().map(|c| json!({
            "id": c.id, "name": c.name, "profession": c.profession, "age": c.age,
            "hp": c.current_hp, "max_hp": c.max_hp, "tp": c.current_tp, "status": c.status,
            "equipment": c.equipment, "attack": c.attack_power, "defense": c.defense_power,
        })).collect::<Vec<_>>(),
        "message": view.message,
    })
}

fn shop_debug_menu(view: &psiv_runtime::ShopView) -> Value {
    json!({
        "mode": format!("{:?}", view.page),
        "root": view.root_selection,
        "item": view.item_selection,
        "confirm": view.confirm_selection,
        "stock": view.stock.iter().map(|item| json!({
            "id": item.item_id, "name": item.name, "price": item.price,
        })).collect::<Vec<_>>(),
        "message": view.message,
        "money": view.money,
    })
}
