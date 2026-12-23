use super::*;
use crate::data_scene::{DataDirection, DataFlag, DataFlagBank, DataModVarCmp};

#[test]
fn compiles_comments_labels_and_nested_if_else_blocks() {
    let src = r#"
        # Example custom mod cutscene
        scene 0x0120
        name "Sandstorm Welcome"
        target_map 0x0010

        if flag(event:0x10) {
            dialogue 1
        } else {
            fade_out
            dialogue 0 cutscene
            set_flag event:0x10
            fade_in
        }

        if not party(1) goto @done
        face leader down
        play_sound 0x81

        @done:
        end
    "#;

    let program = parse_scene_script(src).expect("compile scene script");
    assert_eq!(program.event_id, 0x0120);
    assert_eq!(program.name, "Sandstorm Welcome");
    assert_eq!(program.target_map, Some(0x0010));
    assert!(matches!(
        program.ops[0],
        DataSceneOp::BranchFlag {
            flag: DataFlag {
                bank: DataFlagBank::Event,
                id: 0x10
            },
            if_set: 1,
            if_clear: 3,
        }
    ));
    assert!(matches!(program.ops[2], DataSceneOp::Jump { to: 7 }));
    assert!(matches!(
        program.ops[7],
        DataSceneOp::BranchIfPartyMember {
            who: 1,
            if_present: 8,
            if_absent: 10,
        }
    ));
    assert!(matches!(
        program.ops[8],
        DataSceneOp::Face {
            facing: DataDirection::Down,
            ..
        }
    ));
    assert_eq!(program.ops[10], DataSceneOp::End);
}

#[test]
fn backward_goto_and_append_end_are_supported() {
    let src = r#"
        scene 55
        @retry:
        wait 4
        if not flag(temp:1) goto @retry
    "#;
    let program = parse_scene_script(src).expect("compile backward jump");
    assert_eq!(program.name, "script_0x0037");
    assert!(matches!(
        program.ops[1],
        DataSceneOp::BranchFlag {
            if_set: 2,
            if_clear: 0,
            ..
        }
    ));
    assert_eq!(program.ops[2], DataSceneOp::End);
}

#[test]
fn reports_line_numbers_on_errors() {
    let missing_label = "scene 1\ngoto @missing\nend\n";
    let err = parse_scene_script(missing_label).expect_err("undefined label");
    assert_eq!(err.line, 2);
    assert!(err.message.contains("@missing"));

    let unclosed_if = "scene 1\nif flag(event:1) {\nwait 1\n";
    let err = parse_scene_script(unclosed_if).expect_err("unclosed block");
    assert_eq!(err.line, 2);

    let bad_stmt = "scene 1\nfly_to_dezolis 99\n";
    let err = parse_scene_script(bad_stmt).expect_err("unknown op");
    assert_eq!(err.line, 2);
}

#[test]
fn spanned_parser_recovers_multiple_errors_with_suggestions() {
    let src = "\
scene 0x0100
play_sond 0x81
face leader dwn
goto @don
@done:
end
";
    let (program, report) = parse_scene_script_spanned(src, "scenes/multi.script");
    assert!(program.is_none());
    assert_eq!(report.error_count(), 3, "{report}");

    let errs: Vec<_> = report.errors().collect();
    assert_eq!(errs[0].span.as_ref().unwrap().line, 2);
    assert_eq!(errs[0].span.as_ref().unwrap().col, 1);
    assert_eq!(errs[0].hint.as_deref(), Some("did you mean `play_sound`?"));

    assert_eq!(errs[1].span.as_ref().unwrap().line, 3);
    assert_eq!(errs[1].span.as_ref().unwrap().col, 13);
    assert_eq!(errs[1].hint.as_deref(), Some("did you mean `down`?"));

    assert_eq!(errs[2].span.as_ref().unwrap().line, 4);
    assert_eq!(errs[2].span.as_ref().unwrap().col, 6);
    assert_eq!(errs[2].hint.as_deref(), Some("did you mean `@done`?"));

    let rendered = report.format_with_source(Some(src));
    assert!(rendered.contains("scenes/multi.script:2:1"));
    assert!(rendered.contains("^^^^^^^^^"));
}

#[test]
fn compiles_set_dialogue_tree_by_id_and_symbolic_aliases() {
    let symbols = SceneSymbolTable::new()
        .with_map("Piata", 0x0010)
        .with_map("PiataAcademy", 0x0011)
        .with_item("Monomate", 125)
        .with_sound("Title", 0x81)
        .with_dialogue_tree("DialogueTree2", 2)
        .with_formation("Igglanova", 16);

    let src = "\
scene 0x0200
target_map Piata
set_dialogue_tree tree:2
set_dialogue_tree tree:DialogueTree2
set_dialogue_tree 0x1E0000
play_sound Title
set_saved_music Title
add_item Monomate
remove_item Monomate
start_battle Igglanova
load_map PiataAcademy Piata 4 4 up
end
";
    let (spanned, report) =
        parse_scene_script_spanned_with_symbols(src, "scenes/sym.script", Some(&symbols));
    assert!(report.is_ok(), "{report}");
    let spanned = spanned.expect("program");
    assert_eq!(spanned.program.target_map, Some(0x0010));
    assert_eq!(spanned.op_spans.len(), spanned.program.ops.len());
    assert_eq!(
        spanned.program.ops[0],
        DataSceneOp::SetDialogueTreeById { tree: 2 }
    );
    assert_eq!(
        spanned.program.ops[1],
        DataSceneOp::SetDialogueTreeById { tree: 2 }
    );
    assert_eq!(
        spanned.program.ops[2],
        DataSceneOp::SetDialogueTree { rom_addr: 0x1E0000 }
    );
    assert_eq!(spanned.program.ops[3], DataSceneOp::PlaySound { id: 0x81 });
    assert_eq!(
        spanned.program.ops[4],
        DataSceneOp::SetSavedMusic { id: 0x81 }
    );
    assert_eq!(spanned.program.ops[5], DataSceneOp::AddItem { item: 125 });
    assert_eq!(
        spanned.program.ops[6],
        DataSceneOp::RemoveItem { item: 125 }
    );
    assert_eq!(
        spanned.program.ops[7],
        DataSceneOp::StartBattle { index: 16 }
    );
    assert!(matches!(
        spanned.program.ops[8],
        DataSceneOp::LoadMap {
            map: 0x0011,
            prev_map: 0x0010,
            ..
        }
    ));

    // Unknown symbol names emit spanned diagnostics with closest suggestions.
    let bad_src = "\
scene 0x0201
target_map Piatta
add_item Monomte
play_sound Titl
start_battle Igglanov
set_dialogue_tree tree:DialogueTre2
end
";
    let (bad_prog, bad_report) =
        parse_scene_script_spanned_with_symbols(bad_src, "scenes/bad_sym.script", Some(&symbols));
    assert!(bad_prog.is_none());
    assert_eq!(bad_report.error_count(), 5, "{bad_report}");
    let hints: Vec<_> = bad_report
        .errors()
        .map(|d| d.hint.as_deref().unwrap_or(""))
        .collect();
    assert_eq!(
        hints,
        vec![
            "did you mean `Piata`?",
            "did you mean `Monomate`?",
            "did you mean `Title`?",
            "did you mean `Igglanova`?",
            "did you mean `DialogueTree2`?",
        ]
    );
}

#[test]
fn compiles_mod_flag_and_mod_var_statements_and_conditions() {
    let src = "\
scene 0x4200
if not mod_flag(my-mod:seen) {
    set_mod_flag my-mod:seen
    set_mod_var my-mod:stage 1
} else {
    add_mod_var my-mod:stage -1
}
if mod_var(my-mod:stage >= 1) goto @done
clear_mod_flag my-mod:seen
@done:
end
";
    let program = parse_scene_script(src).expect("compile mod state script");
    assert!(matches!(
        &program.ops[0],
        DataSceneOp::BranchModFlag {
            key,
            if_set: 4,
            if_clear: 1,
        } if key == "my-mod:seen"
    ));
    assert!(matches!(
        &program.ops[5],
        DataSceneOp::BranchModVar {
            key,
            cmp: DataModVarCmp::GreaterOrEqual,
            value: 1,
            if_true: 7,
            if_false: 6,
        } if key == "my-mod:stage"
    ));

    let bad = "scene 0x4201\nset_mod_flag unscoped\nend\n";
    let err = parse_scene_script(bad).expect_err("unscoped mod key must fail closed");
    assert_eq!(err.line, 2);

    // Boundary signed hex and embedded-sign rejection.
    let min_max = "\
scene 0x4202
set_mod_var my-mod:min -0x8000000000000000
set_mod_var my-mod:max 0x7fffffffffffffff
end
";
    let parsed = parse_scene_script(min_max).expect("i64 min/max hex");
    assert_eq!(
        parsed.ops[0],
        DataSceneOp::SetModVar {
            key: "my-mod:min".to_owned(),
            value: i64::MIN,
        }
    );
    assert_eq!(
        parsed.ops[1],
        DataSceneOp::SetModVar {
            key: "my-mod:max".to_owned(),
            value: i64::MAX,
        }
    );
    for invalid in [
        "-0x8000000000000001",
        "0x8000000000000000",
        "-0x-1",
        "-0x-8000000000000000",
        "-0x+1",
        "0x+1",
        "+1",
    ] {
        let src = format!("scene 0x4203\nset_mod_var my-mod:x {invalid}\nend\n");
        assert!(
            parse_scene_script(&src).is_err(),
            "expected invalid i64 literal `{invalid}` to fail"
        );
    }
}
