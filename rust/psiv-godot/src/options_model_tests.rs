use super::*;

#[test]
fn options_model_sections_descriptions_and_defaults_cover_all_tabs() {
    let s = PlayerSettings::default();
    let expected = [
        (OptionsTab::Graphics, 17, 5),
        (OptionsTab::Audio, 10, 3),
        (OptionsTab::Gameplay, 9, 4),
        (OptionsTab::Controls, 3 + KNOWN_INPUT_ACTIONS.len() + 1, 3),
    ];
    for (tab, expected_rows, expected_sections) in expected {
        let rows = rows_for_tab(&s, tab, 2);
        assert_eq!(rows.len(), expected_rows, "{tab:?}");
        let sections = sections_for_tab(&rows);
        assert_eq!(sections.len(), expected_sections, "{tab:?}");
        let covered: usize = sections.iter().map(|sec| sec.row_count).sum();
        assert_eq!(covered, rows.len());
        for row in &rows {
            assert!(!row.label.is_empty(), "{tab:?}");
            assert!(!row.description.is_empty(), "{tab:?}: {}", row.label);
            assert!(row.is_default, "{tab:?}: {}", row.label);
        }
    }
}

#[test]
fn graphics_tab_exercises_presets_monitors_scale_and_resets() {
    let mut s = PlayerSettings::default();

    // Presets require confirm (delta == 0) and apply curated fields.
    assert_eq!(activate_row(&mut s, OptionsTab::Graphics, 0, 1, 2), None);
    assert_eq!(
        activate_row(&mut s, OptionsTab::Graphics, 1, 0, 2),
        Some(RowEffect::PresetApplied(SettingsPreset::ModernCrisp))
    );
    assert!(s.matches_preset(SettingsPreset::ModernCrisp));
    assert_eq!(rows_for_tab(&s, OptionsTab::Graphics, 2)[1].value, "Active");
    assert_eq!(
        activate_row(&mut s, OptionsTab::Graphics, 0, 0, 2),
        Some(RowEffect::PresetApplied(SettingsPreset::RetailPurist))
    );
    assert!(s.matches_preset(SettingsPreset::RetailPurist));

    assert_eq!(
        reset_tab(&mut s, OptionsTab::Graphics),
        RowEffect::WindowLayoutChanged
    );
    assert_eq!(s.graphics, GraphicsSettings::default());

    // Pillarbox style (row 4), Smooth Camera (row 6), Display Monitor (row 13), Menu UI Scale (row 15), Reduce Flashes (row 16).
    assert_eq!(
        activate_row(&mut s, OptionsTab::Graphics, 4, 1, 2),
        Some(RowEffect::GraphicsChanged)
    );
    assert_eq!(s.graphics.pillarbox_style, PillarboxStyle::AlgoStarfield);
    assert!(!rows_for_tab(&s, OptionsTab::Graphics, 2)[4].is_default);

    assert_eq!(
        activate_row(&mut s, OptionsTab::Graphics, 6, 0, 2),
        Some(RowEffect::GraphicsChanged)
    );
    assert!(s.graphics.smooth_camera);
    assert!(!rows_for_tab(&s, OptionsTab::Graphics, 2)[6].is_default);

    assert_eq!(
        activate_row(&mut s, OptionsTab::Graphics, 13, 1, 1),
        Some(RowEffect::WindowLayoutChanged)
    );
    assert_eq!(s.graphics.monitor_index, Some(0));
    assert_eq!(
        rows_for_tab(&s, OptionsTab::Graphics, 1)[13].value,
        "Display 1"
    );
    assert_eq!(
        activate_row(&mut s, OptionsTab::Graphics, 13, 1, 1),
        Some(RowEffect::WindowLayoutChanged)
    );
    assert_eq!(s.graphics.monitor_index, None);

    assert_eq!(
        activate_row(&mut s, OptionsTab::Graphics, 13, -1, 2),
        Some(RowEffect::WindowLayoutChanged)
    );
    assert_eq!(s.graphics.monitor_index, Some(1));
    assert_eq!(
        rows_for_tab(&s, OptionsTab::Graphics, 2)[13].value,
        "Display 2"
    );

    assert_eq!(
        activate_row(&mut s, OptionsTab::Graphics, 15, 1, 2),
        Some(RowEffect::GraphicsChanged)
    );
    assert_eq!(s.graphics.ui_scale_pct, 125);
    assert_eq!(
        activate_row(&mut s, OptionsTab::Graphics, 15, 1, 2),
        Some(RowEffect::GraphicsChanged)
    );
    assert_eq!(s.graphics.ui_scale_pct, 150);

    assert_eq!(
        activate_row(&mut s, OptionsTab::Graphics, 16, 0, 2),
        Some(RowEffect::GraphicsChanged)
    );
    assert!(s.graphics.reduce_flashes);

    // Preset rows have no per-row reset; non-preset rows reset individually.
    assert_eq!(reset_one(&mut s, OptionsTab::Graphics, 0), None);
    assert_eq!(
        reset_one(&mut s, OptionsTab::Graphics, 15),
        Some(RowEffect::GraphicsChanged)
    );
    assert_eq!(s.graphics.ui_scale_pct, 100);
    assert!(!rows_for_tab(&s, OptionsTab::Graphics, 2)[16].is_default);
    assert_eq!(
        reset_tab(&mut s, OptionsTab::Graphics),
        RowEffect::WindowLayoutChanged
    );
    assert_eq!(s.graphics, GraphicsSettings::default());
}

#[test]
fn audio_and_gameplay_tabs_step_new_fields_and_reset() {
    let mut s = PlayerSettings::default();

    // Audio: Mute All (row 5), Menu UI Sounds (row 8), Mute When Unfocused (row 9).
    assert_eq!(
        activate_row(&mut s, OptionsTab::Audio, 5, 0, 1),
        Some(RowEffect::AudioChanged)
    );
    assert!(s.audio.muted);
    assert_eq!(
        activate_row(&mut s, OptionsTab::Audio, 8, 0, 1),
        Some(RowEffect::AudioChanged)
    );
    assert!(!s.audio.ui_sfx_enabled);
    assert_eq!(
        activate_row(&mut s, OptionsTab::Audio, 9, 0, 1),
        Some(RowEffect::AudioChanged)
    );
    assert!(s.audio.mute_on_unfocus);
    assert!(!rows_for_tab(&s, OptionsTab::Audio, 1)[8].is_default);
    assert_eq!(
        reset_one(&mut s, OptionsTab::Audio, 8),
        Some(RowEffect::AudioChanged)
    );
    assert!(s.audio.ui_sfx_enabled);
    assert_eq!(
        reset_tab(&mut s, OptionsTab::Audio),
        RowEffect::AudioChanged
    );
    assert_eq!(s.audio, AudioSettings::default());

    // Gameplay: Battle RNG (row 0), Turbo Badge (row 4), FPS HUD (row 5), Text Speed (row 6), Save Slot Details (row 7), Pause Unfocused (row 8).
    assert_eq!(
        activate_row(&mut s, OptionsTab::Gameplay, 0, 1, 1),
        Some(RowEffect::GameplayChanged)
    );
    assert_eq!(s.gameplay.battle_rng_mode, BattleRngMode::Fair);
    assert_eq!(
        activate_row(&mut s, OptionsTab::Gameplay, 4, 0, 1),
        Some(RowEffect::GameplayChanged)
    );
    assert!(!s.gameplay.show_turbo_badge);
    assert_eq!(
        activate_row(&mut s, OptionsTab::Gameplay, 5, 0, 1),
        Some(RowEffect::GameplayChanged)
    );
    assert!(s.gameplay.show_fps_hud);
    assert_eq!(
        activate_row(&mut s, OptionsTab::Gameplay, 6, 1, 1),
        Some(RowEffect::GameplayChanged)
    );
    assert_eq!(s.gameplay.text_speed, TextSpeed::Fast);
    assert_eq!(
        activate_row(&mut s, OptionsTab::Gameplay, 6, 1, 1),
        Some(RowEffect::GameplayChanged)
    );
    assert_eq!(s.gameplay.text_speed, TextSpeed::Instant);
    assert_eq!(
        activate_row(&mut s, OptionsTab::Gameplay, 7, 0, 1),
        Some(RowEffect::GameplayChanged)
    );
    assert!(s.gameplay.show_save_slot_details);
    assert_eq!(
        activate_row(&mut s, OptionsTab::Gameplay, 8, 0, 1),
        Some(RowEffect::GameplayChanged)
    );
    assert!(s.gameplay.pause_on_unfocus);
    assert_eq!(
        reset_one(&mut s, OptionsTab::Gameplay, 5),
        Some(RowEffect::GameplayChanged)
    );
    assert!(!s.gameplay.show_fps_hud);
    assert_eq!(
        reset_tab(&mut s, OptionsTab::Gameplay),
        RowEffect::GameplayChanged
    );
    assert_eq!(s.gameplay, GameplaySettings::default());
}

#[test]
fn controls_tab_switches_layout_presets_slots_and_resets() {
    let mut s = PlayerSettings::default();

    // Row 1: Control Layout Preset -> Genesis A/B/C updates action bindings cleanly.
    assert_eq!(
        activate_row(&mut s, OptionsTab::Controls, 1, 1, 1),
        Some(RowEffect::InputChanged)
    );
    assert_eq!(s.input.layout_preset, ControlLayoutPreset::GenesisAbc);
    assert_eq!(
        format_binding_slot(&s, "ui_accept", BindingSlot::Primary),
        "C [B]"
    );
    assert_eq!(
        format_binding_slot(&s, "ui_accept", BindingSlot::Secondary),
        "Enter"
    );
    assert!(rows_for_tab(&s, OptionsTab::Controls, 1)[3 + 4].is_default);

    // Mutating one binding flips `is_default` false, and `reset_one` restores Genesis A/B/C defaults.
    s.input
        .bindings
        .get_mut("ui_accept")
        .unwrap()
        .set_key_in_slot(BindingSlot::Secondary, "K".to_owned());
    assert!(!rows_for_tab(&s, OptionsTab::Controls, 1)[3 + 4].is_default);
    assert_eq!(
        reset_one(&mut s, OptionsTab::Controls, 3 + 4),
        Some(RowEffect::InputChanged)
    );
    assert!(rows_for_tab(&s, OptionsTab::Controls, 1)[3 + 4].is_default);

    // Deadzone slider (row 2) steps 5..=60.
    assert_eq!(
        activate_row(&mut s, OptionsTab::Controls, 2, 1, 1),
        Some(RowEffect::InputChanged)
    );
    assert_eq!(s.input.deadzone_pct, 25);

    // Primary and Secondary rebind requests.
    assert_eq!(
        start_rebind(OptionsTab::Controls, 3, BindingSlot::Primary),
        Some(RowEffect::StartRebind {
            action: KNOWN_INPUT_ACTIONS[0].to_owned(),
            slot: BindingSlot::Primary,
        })
    );
    assert_eq!(
        start_rebind(OptionsTab::Controls, 3, BindingSlot::Secondary),
        Some(RowEffect::StartRebind {
            action: KNOWN_INPUT_ACTIONS[0].to_owned(),
            slot: BindingSlot::Secondary,
        })
    );
    assert_eq!(
        start_rebind(OptionsTab::Controls, 2, BindingSlot::Primary),
        None
    );
    assert_eq!(
        activate_row(&mut s, OptionsTab::Controls, 3, 0, 1),
        Some(RowEffect::StartRebind {
            action: KNOWN_INPUT_ACTIONS[0].to_owned(),
            slot: BindingSlot::Primary,
        })
    );

    let reset_row = 3 + KNOWN_INPUT_ACTIONS.len();
    assert_eq!(reset_one(&mut s, OptionsTab::Controls, reset_row), None);
    assert_eq!(
        activate_row(&mut s, OptionsTab::Controls, reset_row, -1, 1),
        None
    );
    assert_eq!(
        activate_row(&mut s, OptionsTab::Controls, reset_row, 0, 1),
        Some(RowEffect::InputChanged)
    );
    assert_eq!(s.input, InputSettings::default());

    assert_eq!(
        rows_for_tab(&s, OptionsTab::Controls, 1)[0].control,
        RowControl::Cycle {
            index: 0,
            count: ControllerGlyphs::ALL.len(),
        }
    );
    assert_eq!(
        rows_for_tab(&s, OptionsTab::Controls, 1)[reset_row].control,
        RowControl::ActionTrigger
    );
}

#[test]
fn audio_preview_maps_master_fm_and_psg_rows() {
    assert_eq!(
        audio_preview_for_row(OptionsTab::Audio, 0),
        Some(AudioPreviewKind::Fm)
    );
    assert_eq!(
        audio_preview_for_row(OptionsTab::Audio, 1),
        Some(AudioPreviewKind::Fm)
    );
    assert_eq!(
        audio_preview_for_row(OptionsTab::Audio, 2),
        Some(AudioPreviewKind::Psg)
    );
    assert_eq!(audio_preview_for_row(OptionsTab::Audio, 3), None);
    assert_eq!(audio_preview_for_row(OptionsTab::Graphics, 0), None);
    assert_eq!(audio_preview_for_row(OptionsTab::Controls, 0), None);
}
