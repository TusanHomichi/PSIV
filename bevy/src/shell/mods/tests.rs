use super::*;

use std::fs;
use std::path::Path;

use bevy::input::ButtonState;
use bevy::input::mouse::MouseButtonInput;
use bevy::ui::{ComputedNode, RelativeCursorPosition};
use bevy::window::{CursorMoved, PrimaryWindow};
use kit_bevy_host::KeyboardEdgeFeeder;
use psiv_data::mods::{ModCatalog, ModProfileDiff, Selection};
use psiv_runtime::{Button, Pad, TitlePhase};
use psiv_shell::mod_boot::boot;
use psiv_shell::pause_model::PauseItem;
use psiv_shell::save_dir::SaveProfileNotice;
use serde_json::json;

use crate::controls::default_sandbox_pack;
use crate::session_host::PsivSessionResource;
use crate::shell::nav::ShellOverlay;
use crate::shell::pause_drawer::{PauseDrawerRoot, ShellInitialOverlay, ShellState};
use crate::shell::tests::{build_shell_test_app_with_mods, press_key_once, unique_temp};
use crate::shell::theme::{BORDER_FOCUS, GLASS_SURFACE_FOCUS};
use crate::windowed::preview_default_settings;
use crate::windowed::settings::{SettingsModPolicy, SettingsState};

fn write_overlay(dir: &Path, id: &str, extra: &serde_json::Value) {
    let mut manifest = json!({
        "schema_version": 1,
        "id": id,
        "name": id,
        "version": "1.0.0",
        "kind": "overlay"
    });
    if let (Some(out), Some(more)) = (manifest.as_object_mut(), extra.as_object()) {
        out.extend(more.clone());
    }
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("mod.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
}

fn click_exact(app: &mut App, entity: Entity) {
    let win = app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(app.world())
        .expect("primary window");
    for mut cursor in app
        .world_mut()
        .query::<&mut RelativeCursorPosition>()
        .iter_mut(app.world_mut())
    {
        cursor.cursor_over = false;
    }
    app.world_mut()
        .entity_mut(entity)
        .get_mut::<RelativeCursorPosition>()
        .expect("cursor component")
        .cursor_over = true;
    app.world_mut().write_message(MouseButtonInput {
        button: MouseButton::Left,
        state: ButtonState::Pressed,
        window: win,
    });
    app.update();
    app.world_mut().write_message(MouseButtonInput {
        button: MouseButton::Left,
        state: ButtonState::Released,
        window: win,
    });
    app.update();
}

fn click_marker<M: Component>(app: &mut App) {
    let entity = app
        .world_mut()
        .query_filtered::<Entity, With<M>>()
        .single(app.world())
        .expect("single button");
    click_exact(app, entity);
}

#[test]
fn vanilla_title_keeps_hud_hidden_and_pause_mods_shows_unconfigured_read_only() {
    let (mut app, root, _) = build_shell_test_app_with_mods(
        "mods-vanilla",
        true,
        ShellInitialOverlay::None,
        SettingsState::neutral(preview_default_settings()),
        None,
        None,
    );
    let mut feeder = KeyboardEdgeFeeder::new();
    app.update();

    // Advance from Sega into Menu: vanilla runs keep ModsHudRoot hidden and ignore KeyM.
    while app
        .world()
        .resource::<PsivSessionResource>()
        .session()
        .title()
        .is_some_and(|t| t.phase != TitlePhase::Menu)
    {
        let phase = app
            .world()
            .resource::<PsivSessionResource>()
            .session()
            .title()
            .map(|t| t.phase);
        let pad = if phase == Some(TitlePhase::PressStart) {
            Pad::new(Button::Speak)
        } else {
            Pad::NEUTRAL
        };
        app.world_mut()
            .resource_mut::<PsivSessionResource>()
            .step_with_pad(pad);
    }
    feeder.step(&mut app, &[]).unwrap();
    let hud_disp = app
        .world_mut()
        .query_filtered::<&Node, With<ModsHudRoot>>()
        .single(app.world())
        .unwrap()
        .display;
    assert_eq!(hud_disp, Display::None);

    press_key_once(&mut feeder, &mut app, KeyCode::KeyM);
    assert!(!app.world().resource::<ModsState>().is_open());

    // Open Pause -> navigate to Mods -> Enter opens Installed Mods over Pause.
    press_key_once(&mut feeder, &mut app, KeyCode::Escape);
    while app
        .world()
        .resource::<ShellState>()
        .pause_state()
        .selected_item()
        != PauseItem::Mods
    {
        press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    }
    press_key_once(&mut feeder, &mut app, KeyCode::Enter);
    assert_eq!(
        app.world().resource::<ShellState>().nav().top(),
        Some(ShellOverlay::Mods)
    );
    assert!(app.world().resource::<ModsState>().is_open());
    assert!(!app.world().resource::<ShellState>().pause_drawer_visible());
    let pause_disp = app
        .world_mut()
        .query_filtered::<&Node, With<PauseDrawerRoot>>()
        .single(app.world())
        .unwrap()
        .display;
    let mods_disp = app
        .world_mut()
        .query_filtered::<&Node, With<ModsOverlayRoot>>()
        .single(app.world())
        .unwrap()
        .display;
    assert_eq!(pause_disp, Display::None);
    assert_eq!(mods_disp, Display::Flex);

    let summary = app
        .world_mut()
        .query_filtered::<&Text, With<ModsSourceSummaryText>>()
        .single(app.world())
        .unwrap()
        .0
        .clone();
    assert!(summary.contains("No mod folder configured"), "{summary}");
    let reload_disp = app
        .world_mut()
        .query_filtered::<&Node, With<ModsReloadButton>>()
        .single(app.world())
        .unwrap()
        .display;
    assert_eq!(reload_disp, Display::None);

    // Hidden Apply & Reload button must ignore stale RelativeCursorPosition clicks.
    click_marker::<ModsReloadButton>(&mut app);
    assert!(
        app.world_mut()
            .resource_mut::<ModsState>()
            .take_pending_request()
            .is_none()
    );

    // Escape closes Mods back to Pause.
    press_key_once(&mut feeder, &mut app, KeyCode::Escape);
    assert!(!app.world().resource::<ModsState>().is_open());
    assert!(app.world().resource::<ShellState>().pause_drawer_visible());

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn folder_hud_toggle_reorder_rescan_suggest_and_validation_work() {
    let fixture_root = unique_temp("mods-fixture");
    fs::create_dir_all(&fixture_root).unwrap();
    let pack = default_sandbox_pack();
    let mods_dir = fixture_root.join("mods");

    write_overlay(&mods_dir.join("core-lib"), "core-lib", &json!({}));
    write_overlay(
        &mods_dir.join("addon-pack"),
        "addon-pack",
        &json!({"requires": {"core-lib": "^1"}}),
    );
    let broken = mods_dir.join("bad-mod");
    write_overlay(&broken, "bad-mod", &json!({}));
    fs::create_dir_all(broken.join("scenes")).unwrap();
    fs::write(
        broken.join("scenes/bad.script"),
        b"scene 0x0001\nname \"bad\"\ntarget_map 0x010\nset_npc_dialogue 99 0\nend\n",
    )
    .unwrap();

    let settings_path = fixture_root.join("settings.json");
    fs::write(
        &settings_path,
        serde_json::to_vec_pretty(&json!({
            "format_version": 3,
            "mods": {
                "root": null,
                "entries": [
                    { "id": "core-lib", "enabled": true },
                    { "id": "addon-pack", "enabled": true },
                    { "id": "bad-mod", "enabled": false }
                ]
            },
            "game": {}
        }))
        .unwrap(),
    )
    .unwrap();
    let settings_bytes_before = fs::read(&settings_path).unwrap();

    let catalog = ModCatalog::scan(&pack, &Selection::Folder(mods_dir.clone()));
    let store = SettingsState::open_for_window(
        Some(&settings_path),
        &catalog.as_ref().unwrap().migration_scan(),
        SettingsModPolicy::AllowEntries,
    )
    .unwrap();
    let source = ModSourceMode::Directory {
        mods_dir: mods_dir.clone(),
    };
    let booted = boot(source.clone(), catalog, &pack, store.mods()).unwrap();
    let title_state = ModTitleState::from_store(source, &pack, &booted.overlay, store.store())
        .with_saves(
            Some(fixture_root.join("saves/mods/core-lib+addon-pack")),
            Some(SaveProfileNotice::Diff(ModProfileDiff {
                added: vec!["addon-pack".to_owned()],
                ..ModProfileDiff::default()
            })),
        );

    let (mut app, root, _) = build_shell_test_app_with_mods(
        "mods-flow",
        true,
        ShellInitialOverlay::None,
        store,
        None,
        Some(title_state),
    );
    let mut feeder = KeyboardEdgeFeeder::new();
    app.update();

    // Hidden during Sega logo phase.
    assert_eq!(
        app.world_mut()
            .query_filtered::<&Node, With<ModsHudRoot>>()
            .single(app.world())
            .unwrap()
            .display,
        Display::None
    );

    // Advance to PressStart -> HUD badge, button, and save notice appear.
    while app
        .world()
        .resource::<PsivSessionResource>()
        .session()
        .title()
        .is_some_and(|t| t.phase != TitlePhase::PressStart)
    {
        app.world_mut()
            .resource_mut::<PsivSessionResource>()
            .step_with_pad(Pad::NEUTRAL);
    }
    feeder.step(&mut app, &[]).unwrap();

    assert_eq!(
        app.world_mut()
            .query_filtered::<&Node, With<ModsHudRoot>>()
            .single(app.world())
            .unwrap()
            .display,
        Display::Flex
    );
    let btn_label = app
        .world_mut()
        .query_filtered::<&Text, With<ModsHudButtonLabel>>()
        .single(app.world())
        .unwrap()
        .0
        .clone();
    assert_eq!(btn_label, "Mods (2) [M]");
    let banner_label = app
        .world_mut()
        .query_filtered::<&Text, With<ModsHudBannerLabel>>()
        .single(app.world())
        .unwrap()
        .0
        .clone();
    assert!(banner_label.contains("2 MODS ACTIVE:"), "{banner_label}");
    assert_eq!(
        app.world_mut()
            .query_filtered::<&Node, With<ModsNoticeContainer>>()
            .single(app.world())
            .unwrap()
            .display,
        Display::Flex
    );

    // Dismissing save notice via OK hides ModsNoticeContainer.
    click_marker::<ModsNoticeDismissButton>(&mut app);
    assert!(app.world().resource::<ModsState>().notice_dismissed());
    assert_eq!(
        app.world_mut()
            .query_filtered::<&Node, With<ModsNoticeContainer>>()
            .single(app.world())
            .unwrap()
            .display,
        Display::None
    );

    // Pressing M opens Installed Mods and hides ModsHudRoot beneath it.
    press_key_once(&mut feeder, &mut app, KeyCode::KeyM);
    assert!(app.world().resource::<ModsState>().is_open());
    assert_eq!(
        app.world_mut()
            .query_filtered::<&Node, With<ModsHudRoot>>()
            .single(app.world())
            .unwrap()
            .display,
        Display::None
    );

    // Move `addon-pack` before `core-lib` -> triggers order problem and shows Apply Suggested Order.
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowLeft);
    assert_eq!(
        app.world_mut()
            .query_filtered::<&Node, With<ModsSuggestButton>>()
            .single(app.world())
            .unwrap()
            .display,
        Display::Flex
    );
    assert_eq!(
        app.world_mut()
            .query_filtered::<&Node, With<ModsProblemText>>()
            .single(app.world())
            .unwrap()
            .display,
        Display::Flex
    );

    // Clicking Apply Suggested Order fixes order cleanly.
    click_marker::<ModsSuggestButton>(&mut app);
    assert_eq!(
        app.world_mut()
            .query_filtered::<&Node, With<ModsProblemText>>()
            .single(app.world())
            .unwrap()
            .display,
        Display::None
    );

    // Add a new mod folder on disk and Rescan.
    write_overlay(&mods_dir.join("extra-mod"), "extra-mod", &json!({}));
    click_marker::<ModsRescanButton>(&mut app);
    assert_eq!(
        app.world()
            .resource::<ModsState>()
            .cached_view()
            .unwrap()
            .rows
            .len(),
        4
    );

    // Enable `bad-mod` and click Apply & Reload -> prevalidation refuses bad scene before touching settings.
    let bad_toggle = app
        .world_mut()
        .query::<(Entity, &ModsRowToggleButton)>()
        .iter(app.world())
        .find(|(_, btn)| {
            let view = app.world().resource::<ModsState>().cached_view().unwrap();
            view.rows.get(btn.row).is_some_and(|r| r.id == "bad-mod")
        })
        .unwrap()
        .0;
    click_exact(&mut app, bad_toggle);
    click_marker::<ModsReloadButton>(&mut app);
    assert_eq!(
        app.world().resource::<ModsState>().status_tone(),
        StatusTone::Error
    );
    assert!(
        app.world_mut()
            .resource_mut::<ModsState>()
            .take_pending_request()
            .is_none()
    );
    assert_eq!(fs::read(&settings_path).unwrap(), settings_bytes_before);

    // Disable `bad-mod` again and press R -> queues valid ModsRequest::Save cleanly.
    let bad_disable = app
        .world_mut()
        .query::<(Entity, &ModsRowToggleButton)>()
        .iter(app.world())
        .find(|(_, btn)| {
            let view = app.world().resource::<ModsState>().cached_view().unwrap();
            view.rows.get(btn.row).is_some_and(|r| r.id == "bad-mod")
        })
        .unwrap()
        .0;
    click_exact(&mut app, bad_disable);
    let extra_enable = app
        .world_mut()
        .query::<(Entity, &ModsRowToggleButton)>()
        .iter(app.world())
        .find(|(_, btn)| {
            let view = app.world().resource::<ModsState>().cached_view().unwrap();
            view.rows.get(btn.row).is_some_and(|r| r.id == "extra-mod")
        })
        .unwrap()
        .0;
    click_exact(&mut app, extra_enable);
    press_key_once(&mut feeder, &mut app, KeyCode::KeyR);
    assert!(
        matches!(
            app.world_mut()
                .resource_mut::<ModsState>()
                .take_pending_request(),
            Some(psiv_shell::mod_ui::manager_state::ModsRequest::Save(_))
        ),
        "valid draft must queue Save request"
    );

    fs::remove_dir_all(&fixture_root).unwrap();
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn stationary_cursor_deferred_scroll_chrome_scale_and_readonly_hold() {
    let fixture_root = unique_temp("mods-ui-guards");
    fs::create_dir_all(&fixture_root).unwrap();
    let pack = default_sandbox_pack();
    let mods_dir = fixture_root.join("mods");
    for name in ["alpha", "beta", "gamma"] {
        write_overlay(&mods_dir.join(name), name, &json!({}));
    }

    // Read-only session (`SettingsState::neutral`) forbids row toggle/move buttons.
    let catalog = ModCatalog::scan(&pack, &Selection::Folder(mods_dir.clone()));
    let source = ModSourceMode::Directory { mods_dir };
    let settings = psiv_data::ModSettings::default();
    let booted = boot(source.clone(), catalog, &pack, &settings).unwrap();
    let ro_title = ModTitleState::from_store(
        source,
        &pack,
        &booted.overlay,
        SettingsState::neutral(preview_default_settings()).store(),
    );
    let (mut ro_app, ro_root, _) = build_shell_test_app_with_mods(
        "mods-ro",
        true,
        ShellInitialOverlay::Mods,
        SettingsState::neutral(preview_default_settings()),
        None,
        Some(ro_title),
    );
    ro_app.update();
    assert_eq!(
        ro_app
            .world_mut()
            .query::<&ModsRowToggleButton>()
            .iter(ro_app.world())
            .count(),
        0
    );
    assert_eq!(
        ro_app
            .world_mut()
            .query::<&ModsRowMoveButton>()
            .iter(ro_app.world())
            .count(),
        0
    );

    // Stationary cursor over row 0 does not hijack ArrowDown; CursorMoved selects hovered row.
    let mut feeder = KeyboardEdgeFeeder::new();
    let mut cards: Vec<(usize, Entity)> = ro_app
        .world_mut()
        .query::<(Entity, &ModsRowCard)>()
        .iter(ro_app.world())
        .map(|(e, c)| (c.0, e))
        .collect();
    cards.sort_by_key(|c| c.0);
    ro_app
        .world_mut()
        .entity_mut(cards[0].1)
        .get_mut::<RelativeCursorPosition>()
        .unwrap()
        .cursor_over = true;

    press_key_once(&mut feeder, &mut ro_app, KeyCode::ArrowDown);
    assert_eq!(
        ro_app.world().resource::<ModsState>().selected_index(),
        Some(1)
    );
    assert_eq!(
        ro_app
            .world()
            .entity(cards[1].1)
            .get::<BackgroundColor>()
            .unwrap()
            .0,
        GLASS_SURFACE_FOCUS
    );
    assert_eq!(
        ro_app
            .world()
            .entity(cards[1].1)
            .get::<BorderColor>()
            .unwrap(),
        &BorderColor::all(BORDER_FOCUS)
    );

    let win = ro_app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(ro_app.world())
        .unwrap();
    ro_app.world_mut().write_message(CursorMoved {
        window: win,
        position: Vec2::new(20.0, 20.0),
        delta: Some(Vec2::new(2.0, 0.0)),
    });
    feeder.step(&mut ro_app, &[]).unwrap();
    assert_eq!(
        ro_app.world().resource::<ModsState>().selected_index(),
        Some(0)
    );

    // Post-layout scroll deferral keeps `scroll_to_focused` armed across rebuild frame.
    // Focus row 2 (`gamma`), seed stale short-content ComputedNode (`max_scroll == 0`),
    // trigger Rescan (press frame rebuilds rows), verify `scroll_to_focused` stays true,
    // then update ComputedNode height to `900 > 300` and verify post-layout scroll applies.
    press_key_once(&mut feeder, &mut ro_app, KeyCode::ArrowDown);
    press_key_once(&mut feeder, &mut ro_app, KeyCode::ArrowDown);
    assert_eq!(
        ro_app.world().resource::<ModsState>().selected_index(),
        Some(2)
    );
    let scroll_entity = ro_app
        .world_mut()
        .query_filtered::<Entity, With<ModsRowsScroll>>()
        .single(ro_app.world())
        .unwrap();
    {
        let mut em = ro_app.world_mut().entity_mut(scroll_entity);
        let mut computed = em.get_mut::<ComputedNode>().unwrap();
        computed.size = Vec2::new(400.0, 300.0);
        computed.content_size = Vec2::new(400.0, 300.0);
        computed.inverse_scale_factor = 1.0;
    }
    let rescan_entity = ro_app
        .world_mut()
        .query_filtered::<Entity, With<ModsRescanButton>>()
        .single(ro_app.world())
        .unwrap();
    ro_app
        .world_mut()
        .entity_mut(rescan_entity)
        .get_mut::<RelativeCursorPosition>()
        .unwrap()
        .cursor_over = true;
    ro_app.world_mut().write_message(MouseButtonInput {
        button: MouseButton::Left,
        state: ButtonState::Pressed,
        window: win,
    });
    ro_app.update();
    assert!(
        ro_app.world().resource::<ModsState>().scroll_to_focused,
        "layout rebuild frame must defer scroll_to_focused"
    );
    {
        let mut em = ro_app.world_mut().entity_mut(scroll_entity);
        let mut computed = em.get_mut::<ComputedNode>().unwrap();
        computed.content_size = Vec2::new(400.0, 900.0);
    }
    ro_app.world_mut().write_message(MouseButtonInput {
        button: MouseButton::Left,
        state: ButtonState::Released,
        window: win,
    });
    ro_app.update();
    let mods = ro_app.world().resource::<ModsState>();
    assert!(!mods.scroll_to_focused);
    assert!(
        mods.scroll_y > 100.0,
        "expected scroll_y > 100, got {}",
        mods.scroll_y
    );

    // Dynamic chrome scaling responds to `ui_scale_pct` changes.
    let size_100 = match ro_app
        .world_mut()
        .query_filtered::<&TextFont, With<ModsCloseLabel>>()
        .single(ro_app.world())
        .unwrap()
        .font_size
    {
        FontSize::Px(px) => px,
        other => panic!("expected Px, got {other:?}"),
    };
    let mut scaled = preview_default_settings();
    scaled.graphics.ui_scale_pct = 150;
    ro_app
        .world_mut()
        .resource_mut::<ShellState>()
        .set_settings(scaled);
    ro_app.update();
    let size_150 = match ro_app
        .world_mut()
        .query_filtered::<&TextFont, With<ModsCloseLabel>>()
        .single(ro_app.world())
        .unwrap()
        .font_size
    {
        FontSize::Px(px) => px,
        other => panic!("expected Px, got {other:?}"),
    };
    assert!(size_150 > size_100);

    fs::remove_dir_all(&fixture_root).unwrap();
    fs::remove_dir_all(&ro_root).unwrap();
}
