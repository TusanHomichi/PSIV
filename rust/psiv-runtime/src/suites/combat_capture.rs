//! Ordinary button edges for save-backed command captures.
//! The fixture supplies the initial party. After the tick-30 battle hook,
//! only Session::frame can change it. Export exactly the tested button tape.

use crate::tape::{Tape, TapeStart, fnv1a64};
use crate::test_pack::{battle_files, fighter_id as id, game_data};
use crate::{
    BattleView, Button, CommandMenuView, MenuPage, MenuView, Pad, Runtime, Session, TargetKind,
};
use psiv_core::battle::{ItemSource, status};
use psiv_data::capture::ShotScheduleEntry;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

mod fission;
pub(super) use fission::fission_commands;

struct Recording {
    slot: Vec<u8>,
    tape: Tape,
    shots: Vec<(u64, &'static str)>,
}

impl Recording {
    fn new(slot: Vec<u8>) -> Self {
        let start = TapeStart::Save {
            hash: fnv1a64(&slot),
        };
        Self {
            slot,
            tape: Tape::new(start),
            shots: vec![],
        }
    }

    fn mark(&mut self, name: &'static str) {
        // A schedule's T is pre-input. Photograph the last completed update.
        let tick = self.tape.pads.len() as u64 + 1;
        assert!(self.shots.last().is_none_or(|(last, _)| *last < tick));
        assert!(!self.shots.iter().any(|(_, previous)| name == *previous));
        self.shots.push((tick, name));
    }

    fn export(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let dir = dir.canonicalize()?;
        if dir.read_dir()?.next().transpose()?.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "use an empty fixture directory",
            ));
        }
        let shots = dir.join("shots");
        let name = |base, ext| {
            shots
                .join(format!("{base}.{ext}"))
                .into_os_string()
                .into_string()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "non-UTF-8 shot path"))
        };
        let schedule = self
            .shots
            .iter()
            .map(|&(tick, base)| {
                Ok(ShotScheduleEntry {
                    tick,
                    shot: name(base, "png")?,
                    state: Some(name(base, "json")?),
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        assert_eq!(
            schedule.last().unwrap().tick,
            self.tape.pads.len() as u64 + 1
        );
        fs::create_dir(&shots)?;
        fs::File::create_new(dir.join("slot_1.sram"))?.write_all(&self.slot)?;
        fs::File::create_new(dir.join("commands.tape"))?
            .write_all(self.tape.render().as_bytes())?;
        let mut json = serde_json::to_vec_pretty(&schedule)?;
        json.push(b'\n');
        fs::File::create_new(shots.join("schedule.json"))?.write_all(&json)
    }
}

struct Round {
    session: Session,
    view: BattleView,
    recording: Recording,
}

impl Round {
    fn at_hook(runtime: &Runtime, autoclose: bool) -> (Session, Recording) {
        let mut recording = Recording::new(runtime.slot_bytes(0).unwrap());
        let mut session = Session::start(game_data())
            .with_battles(battle_files().clone())
            .from_slot_bytes(&recording.slot, 0)
            .unwrap();
        session.set_scene_dialogue_autoclose(autoclose);
        // The battle and event hooks run before the thirtieth frame.
        for _ in 1..30 {
            recording.tape.pads.push(Pad::NEUTRAL.bits());
            assert!(session.frame(Pad::NEUTRAL).battle.is_none());
        }
        (session, recording)
    }

    fn enter(runtime: &Runtime, formation: u16) -> Self {
        let (mut session, recording) = Self::at_hook(runtime, false);
        let view = session.debug_battle(formation).view.unwrap();
        let mut round = Self {
            session,
            view,
            recording,
        };
        round.step(Pad::NEUTRAL);
        round
    }

    fn begin(runtime: &Runtime) -> Self {
        let mut round = Self::enter(runtime, 0x8a);
        round.wait_for_top();
        round.tap(Button::Speak);
        round.menu(1, MenuPage::Actions);
        round
    }

    fn step(&mut self, pad: Pad) {
        self.recording.tape.pads.push(pad.bits());
        let battle = self.session.frame(pad).battle.unwrap();
        assert_eq!(battle.fault, None);
        self.view = battle.view.unwrap();
    }

    fn wait_for_top(&mut self) {
        self.observe_round(|_| {});
    }

    fn observe_round(&mut self, mut observe: impl FnMut(&mut Self)) {
        for _ in 0..3000 {
            observe(self);
            if self.view.ready && matches!(self.view.menu, Some(MenuView::Top { width: None, .. }))
            {
                assert_eq!(self.view.cursor, 0);
                return;
            }
            let confirm = self.view.current.is_some_and(|b| b.waits_for_confirm)
                && self.recording.tape.pads.last() == Some(&Pad::NEUTRAL.bits());
            self.step(if confirm {
                Pad::new(Button::Speak)
            } else {
                Pad::NEUTRAL
            });
        }
        panic!(
            "no command window at tick {}",
            self.recording.tape.pads.len()
        );
    }

    fn tap(&mut self, button: Button) {
        self.step(Pad::new(button));
        for _ in 0..64 {
            self.step(Pad::NEUTRAL);
            match &self.view.menu {
                Some(MenuView::Commands(menu)) if menu.settling => {}
                Some(MenuView::Top { width: Some(_), .. }) => {}
                _ => return,
            }
        }
        panic!("window did not settle after {button:?}");
    }

    fn menu(&self, actor: u8, page: MenuPage) -> &CommandMenuView {
        let Some(MenuView::Commands(menu)) = &self.view.menu else {
            panic!(
                "expected actor {actor}, page {page:?} at tick {}",
                self.recording.tape.pads.len()
            );
        };
        assert_eq!(
            (menu.actor, menu.page, menu.settling),
            (Some(actor), page, false)
        );
        menu
    }

    fn select_action(&mut self, actor: u8, column: usize) {
        let start = self.menu(actor, MenuPage::Actions).cursor;
        // A returning party member remembers the last command.
        for _ in column..start {
            self.tap(Button::Left);
        }
        for _ in start..column {
            self.tap(Button::Right);
        }
        assert_eq!(self.menu(actor, MenuPage::Actions).cursor, column);
    }

    fn open(&mut self, actor: u8, page: MenuPage, column: usize) {
        self.select_action(actor, column);
        self.tap(Button::Speak);
        self.menu(actor, page);
    }

    fn aim(&mut self, actor: u8, what: TargetKind, target: u8, name: &'static str) {
        let page = MenuPage::Targets(what);
        self.tap(Button::Speak);
        let menu = self.menu(actor, page);
        let wanted = menu.targets.iter().position(|&id| id == target).unwrap();
        for _ in menu.cursor..wanted {
            self.tap(Button::Down);
        }
        let menu = self.menu(actor, page);
        assert_eq!(menu.targets[menu.cursor], target);
        self.recording.mark(name);
        self.tap(Button::Speak);
    }

    fn next_round(&mut self) {
        assert!(!self.view.ready);
        self.wait_for_top();
        self.recording.mark("after-round");
    }

    fn export(self, key: &str) {
        if let Some(dir) = std::env::var_os(key) {
            self.recording.export(Path::new(&dir)).unwrap();
        }
    }
}

#[test]
fn export_binds_the_original_slot_and_observes_completed_inputs_without_overwriting() {
    let dir = psiv_testkit::scratch_dir("battle capture");
    let path = dir.path().canonicalize().unwrap();
    let mut recording = Recording::new(b"private test slot".to_vec());
    recording.tape.pads.resize(30, 0);
    recording.mark("entry");
    recording.tape.pads.push(Pad::new(Button::Speak).bits());
    recording.tape.pads.push(Pad::NEUTRAL.bits());
    recording.mark("window");
    let slot = path.join("slot_1.sram");
    fs::write(&slot, b"preserve").unwrap();
    assert_eq!(
        recording.export(&path).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(&slot).unwrap(), b"preserve");
    assert!(!path.join("shots").exists());

    fs::remove_file(&slot).unwrap();
    recording.export(&path).unwrap();
    let bytes = fs::read(slot).unwrap();
    assert_eq!(bytes, recording.slot);
    let tape = Tape::parse(&fs::read_to_string(path.join("commands.tape")).unwrap()).unwrap();
    assert_eq!(
        tape.start,
        TapeStart::Save {
            hash: fnv1a64(&bytes)
        }
    );
    assert_eq!(&tape.pads[..30], &[0; 30]);
    assert_eq!(&tape.pads[30..], &[0x20, 0]);
    let shots = path.join("shots");
    let schedule_bytes = fs::read(shots.join("schedule.json")).unwrap();
    assert!(schedule_bytes.ends_with(b"\n"));
    let entries: Vec<ShotScheduleEntry> = serde_json::from_slice(&schedule_bytes).unwrap();
    assert_eq!(entries.len(), 2);
    for (row, (tick, name)) in entries.iter().zip([(31, "entry"), (33, "window")]) {
        assert_eq!(row.tick, tick);
        assert_eq!(Path::new(&row.shot), shots.join(format!("{name}.png")));
        assert_eq!(
            Path::new(row.state.as_ref().unwrap()),
            shots.join(format!("{name}.json"))
        );
    }
    assert_eq!(
        recording.export(&path).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
}

pub(super) fn technique_commands(runtime: &Runtime) {
    let mut r = Round::begin(runtime);
    r.open(1, MenuPage::Techniques, 1);
    r.aim(1, TargetKind::Technique(24), 1, "heal");
    r.open(2, MenuPage::Techniques, 1);
    r.tap(Button::Down);
    r.tap(Button::Down);
    r.recording.mark("techniques");
    r.aim(2, TargetKind::Technique(1), 7, "target");
    r.open(3, MenuPage::Techniques, 1);
    assert_eq!(r.menu(3, MenuPage::Techniques).techniques[0].id, 20);
    r.recording.mark("gelun");
    r.tap(Button::Speak);
    r.next_round();
    let party = r.session.runtime().battle_roster().unwrap();
    for (actor, tp) in [(1, 7), (2, 37), (3, 20)] {
        assert_eq!(party.get(id(actor)).unwrap().stats.curr_tp, tp);
    }
    assert!(party.get(id(1)).unwrap().stats.curr_hp > 20);
    r.export("PSIV_COMBAT_SMOKE_SAVE_DIR");
}

pub(super) fn skill_commands(runtime: &Runtime) {
    let mut r = Round::begin(runtime);
    r.open(1, MenuPage::Skills, 2);
    let skills = r.menu(1, MenuPage::Skills);
    assert_eq!(skills.skills[0].remaining, 3);
    assert_eq!(skills.list.as_ref().unwrap().entries[0].value, Some(3));
    r.recording.mark("earth");
    r.aim(1, TargetKind::Skill(31), 6, "target");
    r.open(2, MenuPage::Skills, 2);
    r.recording.mark("vortex");
    r.aim(2, TargetKind::Skill(6), 7, "second-target");
    r.open(3, MenuPage::Skills, 2);
    assert_eq!(r.menu(3, MenuPage::Skills).skills[0].id, 47);
    r.recording.mark("vision");
    r.tap(Button::Speak);
    r.next_round();
    let party = r.session.runtime().battle_roster().unwrap();
    for (actor, uses, tp, dex) in [(1, 2, 10, 13), (2, 4, 40, 21), (3, 4, 25, 13)] {
        let stats = &party.get(id(actor)).unwrap().stats;
        assert_eq!(
            (
                stats.curr_skill_uses[0],
                stats.curr_tp,
                stats.dexterity.battle
            ),
            (uses, tp, dex)
        );
    }
    r.tap(Button::Speak);
    r.open(1, MenuPage::Skills, 2);
    let skills = r.menu(1, MenuPage::Skills);
    assert_eq!(skills.skills[0].remaining, 2);
    assert_eq!(skills.list.as_ref().unwrap().entries[0].value, Some(2));
    r.recording.mark("remaining");
    r.export("PSIV_SKILL_SMOKE_SAVE_DIR");
}

pub(super) fn item_commands(runtime: &Runtime) {
    let mut r = Round::begin(runtime);
    r.select_action(1, 3);
    r.recording.mark("actions");
    let item = |item, index| TargetKind::Item {
        item,
        source: ItemSource::Inventory(index),
    };
    r.tap(Button::Speak);
    r.menu(1, MenuPage::Items);
    r.tap(Button::Right);
    r.tap(Button::Down);
    r.tap(Button::Down);
    r.recording.mark("dynamite");
    r.aim(1, item(139, 2), 7, "enemy-target");
    r.open(2, MenuPage::Items, 3);
    r.tap(Button::Down);
    r.tap(Button::Down);
    r.tap(Button::Down);
    r.recording.mark("monomate");
    r.aim(2, item(125, 0), 3, "ally-target");
    r.open(3, MenuPage::Items, 3);
    r.tap(Button::Right);
    r.tap(Button::Down);
    let menu = r.menu(3, MenuPage::Items);
    // The five inventory rows follow this actor's equipment. The first
    // and third copies are already spoken for. The middle one is selectable.
    let inventory = &menu.rows[menu.rows.len() - 5..];
    assert_eq!(menu.cursor, menu.rows.len() - 4);
    assert_eq!(
        inventory.iter().map(|row| row.enabled).collect::<Vec<_>>(),
        [false, true, false, true, true]
    );
    let list = menu.list.as_ref().unwrap();
    assert_eq!(
        list.entries
            .iter()
            .map(|entry| entry.enabled)
            .collect::<Vec<_>>(),
        [false, true, false, true]
    );
    r.recording.mark("reserved");
    r.aim(3, item(128, 1), 3, "cure");
    r.next_round();
    let runtime = r.session.runtime();
    assert_eq!(
        &runtime.game().inventory().slots()[..5],
        &[0, 0, 0, 130, 144]
    );
    let party = runtime.battle_roster().unwrap();
    let hahn = &party.get(id(3)).unwrap().stats;
    assert_eq!(hahn.status & status::POISONED, 0);
    assert!(hahn.curr_hp > 1);
    assert!(!party.get(id(7)).unwrap().is_alive());
    r.tap(Button::Speak);
    r.open(1, MenuPage::Items, 3);
    r.tap(Button::Right);
    let list = r.menu(1, MenuPage::Items).list.as_ref().unwrap();
    assert_eq!(list.entries.len(), 2);
    assert!(list.entries.iter().all(|entry| entry.enabled));
    r.recording.mark("remaining");
    r.export("PSIV_ITEM_SMOKE_SAVE_DIR");
}

fn enemy_button(view: &BattleView, attack: bool) -> Option<Button> {
    if !view.ready {
        // This includes the item-drop prompt after a win, even when the
        // displayed text contains neither the victory nor level-up message.
        return view
            .current
            .is_some_and(|beat| beat.waits_for_confirm)
            .then_some(Button::Speak);
    }
    match &view.menu {
        // This observer samples the cursor even during window growth.
        // Let the battle ignore early edges. Skipping them here changes
        // later turn rolls and loses the reward prompt we need to exercise.
        Some(MenuView::Top { cursor: 0, .. }) => Some(Button::Speak),
        Some(MenuView::Commands(menu)) => match menu.page {
            MenuPage::Actions => {
                let desired = if attack { 0 } else { 4 };
                Some(match (desired + 5 - menu.cursor) % 5 {
                    0 => Button::Speak,
                    1 | 2 => Button::Right,
                    _ => Button::Left,
                })
            }
            MenuPage::Targets(TargetKind::Attack) if attack => Some(Button::Speak),
            other => panic!("unexpected command page {other:?}"),
        },
        _ => None,
    }
}

#[test]
fn enemy_capture_confirms_drop_prompts_only_when_the_beat_needs_input() {
    let mut view = BattleView::command_idle(vec![], vec![]);
    view.ready = false;
    view.menu = None;
    for waits in [false, true] {
        view.current = Some(crate::BeatView {
            beat: crate::BattleBeat::ItemDrop,
            remaining: 0,
            total: 0,
            waits_for_confirm: waits,
        });
        assert_eq!(enemy_button(&view, true), waits.then_some(Button::Speak));
    }
}

/// A durability fixture for the enemy's real AI. A menu selection is a press
/// and release, with six more neutral ticks between decisions like the
/// original interactive observer. Do not select ATTACK before the message.
pub(super) fn enemy_commands(runtime: &Runtime) {
    let mut r = Round::enter(runtime, 150);
    let money = r.session.runtime().game().money();
    let mut defended = [false; 3];
    let mut acid_hp = None;
    let mut after_acid = false;
    let mut victory = false;
    let mut item_drop = false;
    assert!(!runtime.game().inventory().contains(128));
    let mut cooldown = 0;
    while r.session.battle_active() {
        let tick = r.recording.tape.pads.len() + 1;
        assert!(tick <= 12_000, "no field return after Acid Breath");
        if tick == 300 {
            r.recording.mark("observed");
        }
        let view = &r.view;
        // The original observer recorded state before the press and
        // captured after that frame's draw. Preserve both boundaries.
        let mut after_draw = None;
        if let Some(crate::BattleBeat::Defense(actor)) = view.current.map(|beat| beat.beat) {
            defended[actor.slot()] = true;
        }
        let party_hp = || view.party.iter().map(|p| u32::from(p.hp)).sum::<u32>();
        if view.message == "ACIDBREATH" && acid_hp.is_none() {
            acid_hp = Some(party_hp());
            r.recording.mark("acid-breath-state");
            after_draw = Some("acid-breath");
        }
        if view.ready
            && !after_acid
            && let Some(hp) = acid_hp
        {
            assert_eq!(defended, [true; 3]);
            assert!(party_hp() < hp, "the breath must do damage");
            after_acid = true;
            r.recording.mark("after-acid-breath-state");
            after_draw = Some("after-acid-breath");
        }
        if !victory && view.finishing && view.reward_meseta == 30 {
            victory = true;
            r.recording.mark("victory");
        }
        if !item_drop
            && let Some(crate::BeatView {
                beat: crate::BattleBeat::ItemDrop,
                waits_for_confirm: true,
                ..
            }) = view.current
        {
            assert!(victory);
            item_drop = true;
            r.recording.mark("item-drop");
        }
        let pad = if cooldown > 0 {
            cooldown -= 1;
            Pad::NEUTRAL
        } else if let Some(button) = enemy_button(view, after_acid) {
            cooldown = 7;
            Pad::new(button)
        } else {
            Pad::NEUTRAL
        };
        r.step(pad);
        if let Some(name) = after_draw {
            r.recording.mark(name);
        }
    }
    assert!(after_acid && victory && item_drop);
    assert!(r.session.runtime().game().inventory().contains(128));
    assert_eq!(r.session.runtime().game().money(), money + 30);
    // Observe a full second back in the field without further input.
    for _ in 0..60 {
        r.recording.tape.pads.push(Pad::NEUTRAL.bits());
        let frame = r.session.frame(Pad::NEUTRAL);
        assert_eq!(frame.mode, crate::FrameMode::Field);
        assert!(frame.battle.is_none());
    }
    assert_eq!(r.session.activity(), crate::Activity::Field);
    r.recording.mark("field-return");
    r.export("PSIV_ENEMY_ATTACK_SAVE_DIR");
}
