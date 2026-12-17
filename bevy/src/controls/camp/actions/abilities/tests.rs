use super::super::super::Run;
use super::{Action::*, Button::*, MenuPage::*, *};
use psiv_core::battle::{StatPair, StatTriple, Stats};
use psiv_core::{CharId, GameState, RetailLocation, RetailSave};
use psiv_runtime::{CampCharacter, PartyStatus, Session, SkillEntry, TargetKind, TechniqueEntry};

struct Probe(Commands, Run);

impl Probe {
    fn new(trial: Trial) -> Self {
        let cmd = Commands {
            trial,
            money: 0,
            tp: 0,
            casts: Vec::new(),
            saw_sleep: false,
            saw_crash: false,
            saw_brose: false,
            rounds: 0,
            crashes: 0,
            current: None,
        };
        Self(cmd, Run::default())
    }

    fn ok(&mut self, v: BattleView, want: Action) {
        assert_eq!(self.0.battle(&v).unwrap(), want);
    }

    fn err(&mut self, v: BattleView, want: &str) {
        let got = self.0.battle(&v).unwrap_err();
        assert!(got.contains(want), "expected `{want}` in `{got}`");
    }

    fn paced(&mut self, v: BattleView, want: Action, cooldown: usize) {
        assert_eq!(self.1.next_action(|| self.0.battle(&v)).unwrap(), want);
        for _ in 0..cooldown {
            assert_eq!(self.1.next_action(|| panic!("in cooldown")).unwrap(), Wait);
        }
    }

    fn assert_details(&self, want: Value) {
        let mut out = json!({});
        self.0.describe(&mut out);
        assert_eq!(out, want);
    }
}

fn view(ch: u8, page: MenuPage, cursor: usize, f: impl FnOnce(&mut CommandMenuView)) -> BattleView {
    let mut m = CommandMenuView {
        growing: None,
        settling: false,
        strip: None,
        list: None,
        title: String::new(),
        page,
        rows: Vec::new(),
        cursor,
        actor: Some(1),
        character: Some(ch),
        party: Vec::new(),
        enemies: Vec::new(),
        techniques: Vec::new(),
        skills: Vec::new(),
        targets: Vec::new(),
    };
    f(&mut m);
    BattleView {
        ready: true,
        menu: Some(MenuView::Commands(Box::new(m))),
        ..BattleView::default()
    }
}

fn menu(ch: u8, page: MenuPage, cursor: usize) -> BattleView {
    view(ch, page, cursor, |_| {})
}

fn beat(msg: &str, ready: bool) -> BattleView {
    BattleView {
        ready,
        message: msg.to_owned(),
        ..BattleView::default()
    }
}

fn techs(ch: u8, cursor: usize, list: &[(u8, bool)]) -> BattleView {
    view(ch, Techniques, cursor, |m| {
        for &(id, available) in list {
            m.techniques.push(TechniqueEntry {
                id,
                name: String::new(),
                cost: 0,
                available,
            });
        }
    })
}

fn skills(page: MenuPage, cursor: usize, list: &[(u8, bool)]) -> BattleView {
    view(4, page, cursor, |m| {
        for &(id, available) in list {
            m.skills.push(SkillEntry {
                id,
                name: String::new(),
                remaining: u8::from(available),
                available,
            });
        }
    })
}

fn targets(id: u8, cursor: usize, ids: &[u8]) -> BattleView {
    let page = Targets(TargetKind::Technique(id));
    view(8, page, cursor, |m| m.targets = ids.to_vec())
}

fn party_open(members: &[(u8, u16, u8)]) -> BattleView {
    view(8, Actions, 0, |m| {
        for &(fighter, hp, status) in members {
            m.party.push(PartyStatus {
                fighter,
                name: "".into(),
                hp,
                max_hp: 100,
                tp: 50,
                status,
            });
        }
    })
}

fn rec(label: &str, pause: u8) -> Action {
    Record(label.into(), pause)
}

fn rp(label: &str, key: Button) -> Action {
    RecordAndPress(label.into(), key)
}

#[test]
fn rimit_round_opening_timing_defend_and_refusals() {
    let mut p = Probe::new(Trial::Rimit);
    p.ok(BattleView::command_idle(vec![], vec![]), Press(Speak));
    assert_eq!(p.0.rounds, 0);
    // Round opening combines observation + press (1 release + 8 cooldown ticks).
    p.paced(menu(8, Actions, 0), rp("round-01", Right), 9);
    let mut unready = menu(8, Actions, 1);
    unready.ready = false;
    p.ok(unready, Wait);
    p.ok(menu(8, Actions, 1), Press(Speak));
    let list = [1, 2, 3, 4, 5, 23].map(|id| (id, true));
    p.ok(techs(8, 0, &list), Press(Right));
    p.ok(techs(8, 4, &list), Press(Down));
    p.ok(techs(8, 5, &list), Press(Speak));
    p.err(techs(8, 0, &[(23, false)]), "technique 23 unavailable");
    p.err(targets(23, 0, &[6]), "unexpected RIMIT target");
    p.err(menu(8, Items, 0), "unexpected command");
    p.ok(menu(0, Actions, 0), Press(Left));
    p.ok(menu(0, Actions, 4), Press(Speak));
    assert_eq!(p.0.rounds, 0);
    p.ok(beat("", false), Wait);
    p.ok(beat("", true), Press(Speak));
    assert_eq!(p.0.rounds, 1);
    // Cast/sleep checkpoints pause 15 ticks once each.
    for (msg, label) in [("Actor: RIMIT", "rimit"), ("Foe asleep!", "enemy-asleep")] {
        p.paced(beat(msg, false), rec(label, 15), 15);
        p.ok(beat(msg, false), Wait);
    }
    p.ok(menu(8, Actions, 1), rp("round-02", Left));
    p.ok(menu(0, Actions, 4), Press(Right));
    p.ok(menu(0, Targets(TargetKind::Attack), 0), Press(Speak));
    p.assert_details(json!({"casts": [23]}));
}

#[test]
fn recovery_targets_exact_allies_and_requires_hahn_alive_and_sealed_for_regen() {
    let mut p = Probe::new(Trial::Recovery);
    p.ok(beat("Actor: REGEN", false), Wait);
    let s = status::TECH_SEALED;
    let hahn_sealed = [(1, 50, 0), (2, 40, 0), (3, 20, s)];
    let labels = ["anti", "rimpa", "rever", "regen"];
    for (i, &(id, target, shown)) in RECOVERY.iter().enumerate() {
        if i == 3 {
            for bad in [
                &[][..],
                &[(3, 0, s)],
                &[(3, 20, 0)],
                &[(3, 20, s | status::POISONED)],
                &[(2, 20, s)],
            ] {
                p.err(party_open(bad), "REVER did not restore Hahn");
            }
        }
        let party = if i == 3 { &hahn_sealed[..] } else { &[] };
        p.ok(party_open(party), rp(&format!("round-{:02}", i + 1), Right));
        if i == 0 {
            p.err(techs(8, 0, &[(id, false)]), "technique 34 unavailable");
            p.err(targets(id, 0, &[1, 3]), "missing recovery target");
        }
        p.ok(techs(8, 0, &[(99, true), (id, true)]), Press(Down));
        p.ok(techs(8, 1, &[(99, true), (id, true)]), Press(Speak));
        p.ok(targets(id, 0, &[1, 2, 3]), Press(Down));
        let row = usize::from(target - 1);
        p.ok(targets(id, row, &[1, 2, 3]), Press(Speak));
        p.ok(menu(0, Actions, 0), Press(Left));
        p.ok(beat("", false), Wait);
        let msg = format!("Actor: {shown}");
        p.ok(beat(&msg, false), rec(labels[i], 15));
        p.ok(beat(&msg, false), Wait);
    }
    p.ok(menu(8, Actions, 1), rp("round-05", Left));
    p.ok(menu(0, Actions, 4), Press(Right));
    p.assert_details(json!({"casts": [34, 35, 36, 37]}));
}

#[test]
fn an_opening_strip_still_gets_the_recorded_press_before_the_cooldown() {
    // The historical driver did not wait for strip growth to finish.
    let mut p = Probe::new(Trial::Rimit);
    let growing = view(8, Actions, 0, |m| m.settling = true);
    p.paced(growing, rp("round-01", Right), 9);
    p.ok(menu(8, Actions, 0), Press(Right));
}

#[test]
fn the_command_must_belong_to_the_observed_actor_and_target_page() {
    for order in [Order::Crash, Order::Tech(17, None)] {
        for character in [None, Some(0), Some(8)] {
            let frame = view(4, Actions, 0, |m| m.character = character);
            let Some(MenuView::Commands(m)) = frame.menu else {
                unreachable!()
            };
            assert!(
                command_button(&m, order).is_err(),
                "{order:?} {character:?}"
            );
        }
    }
    for (actor, kind, order) in [
        (8, TargetKind::Attack, Order::Tech(34, Some(2))),
        (8, TargetKind::Technique(35), Order::Tech(34, Some(2))),
        (0, TargetKind::Technique(34), Order::Tech(34, Some(2))),
        (0, TargetKind::Attack, Order::Tech(23, None)),
        (4, TargetKind::Attack, Order::Crash),
        (4, TargetKind::Skill(33), Order::Crash),
        (4, TargetKind::Skill(34), Order::Attack),
    ] {
        let frame = view(actor, Targets(kind), 0, |m| m.targets = vec![2]);
        let Some(MenuView::Commands(m)) = frame.menu else {
            unreachable!()
        };
        assert!(
            command_button(&m, order).is_err(),
            "{actor} {kind:?} {order:?}"
        );
    }
}

#[test]
fn death_abilities_orders_crash_brose_repeat_crash_exhaustion_and_counts() {
    let mut p = Probe::new(Trial::Death);
    let act = |c, avail| skills(Actions, c, &[(34, avail)]);
    p.ok(act(0, true), rp("round-01", Right));
    p.ok(act(2, true), Press(Speak));
    p.err(skills(Skills, 0, &[(34, false)]), "CRASH unavailable");
    p.ok(skills(Skills, 0, &[(1, true), (34, true)]), Press(Down));
    p.ok(skills(Skills, 1, &[(1, true), (34, true)]), Press(Speak));
    p.ok(menu(4, Targets(TargetKind::Skill(34)), 0), Press(Speak));
    p.ok(beat("", false), Wait);
    // CRASH and BROSE record with zero pause.
    p.paced(beat("Actor: CRASH", false), rec("crash", 0), 0);
    p.paced(beat("Actor: CRASH", true), Press(Speak), 9);
    p.ok(act(0, true), rp("round-02", Right));
    p.ok(act(1, true), Press(Speak));
    p.err(techs(4, 0, &[(17, false)]), "technique 17 unavailable");
    p.ok(techs(4, 0, &[(17, true)]), Press(Speak));
    p.err(
        menu(4, Targets(TargetKind::Technique(17)), 0),
        "unexpected BROSE target",
    );
    p.ok(beat("Actor: BROSE", true), rp("brose", Speak));
    p.ok(beat("Actor: BROSE", true), Press(Speak));
    p.ok(act(2, true), rp("round-03", Speak));
    p.ok(beat("", false), Wait);
    p.ok(act(2, false), rp("round-04", Left));
    p.ok(act(0, false), Press(Speak));
    let mut win = menu(4, Actions, 0);
    win.message = "Victory!".into();
    p.ok(win.clone(), Press(Speak));
    p.ok(win, Press(Speak));
    p.assert_details(json!({"submitted_rounds": 4, "crash_commands": 2}));
    let mut shared = act(0, true);
    shared.message = "Actor: CRASH".into();
    Probe::new(Trial::Death).err(shared, "share an observation");
}

fn victory_stats(id: u8) -> Stats {
    Stats {
        name_bytes: [id + 1, 0xFE, 0, 0, 0, 0],
        profession: 1,
        level: 5,
        experience: 0,
        curr_hp: 50,
        max_hp: 50,
        curr_tp: 50,
        max_tp: 50,
        status: 0,
        strength: StatTriple::uniform(10),
        mental: StatTriple::uniform(10),
        agility: StatTriple::uniform(10),
        dexterity: StatTriple::uniform(10),
        attack: StatPair::uniform(20),
        defence: StatPair::uniform(20),
        mental_defence: StatPair::uniform(20),
        element_props: [0; 14],
        element_shadow: [0; 14],
        weapon_elements: [0; 2],
        equipment: [0; 4],
        techniques: [0; 16],
        skills: [0; 8],
        curr_skill_uses: [0; 8],
        max_skill_uses: [0; 8],
        physical_prop_save: 0,
        enemy_id: 0,
        gain_exp_flag: false,
    }
}

fn victory_session(trial: Trial, edit: impl FnOnce(&mut GameState)) -> Session {
    let pack = crate::controls::default_sandbox_pack();
    let data = psiv_data::GameData::load(&pack).unwrap();
    let battles = psiv_data::BattleFiles::load(&pack).unwrap();
    let mut game = GameState::new();
    game.set_money(106);
    for id in 0..11u8 {
        game.roster_mut()
            .seat(CharId(id), victory_stats(id))
            .unwrap();
    }
    game.set_party(match trial {
        Trial::Death => [Some(CharId(4)), None, None, None, None],
        Trial::Rimit | Trial::Recovery => [
            Some(CharId(8)),
            Some(CharId(0)),
            Some(CharId(2)),
            None,
            None,
        ],
    });
    match trial {
        Trial::Rimit => {
            game.roster_mut().get_mut(CharId(8)).unwrap().curr_tp = 10;
        }
        Trial::Recovery => {
            game.roster_mut().get_mut(CharId(8)).unwrap().curr_tp = 5;
        }
        Trial::Death => {
            let gryz = game.roster_mut().get_mut(CharId(4)).unwrap();
            gryz.curr_tp = 4;
            gryz.skills[0] = 34;
            gryz.curr_skill_uses[0] = 5;
        }
    }
    edit(&mut game);
    let save = RetailSave {
        snapshot: game.snapshot(),
        location: RetailLocation {
            map_index: 0x010,
            char_x: 11 * 16,
            char_y: 7 * 16,
            ..RetailLocation::default()
        },
    };
    let mut session = Session::start(data)
        .with_battles(battles)
        .from_save(save)
        .expect("sandbox victory fixture");
    assert!(session.open_camp_menu(), "camp opens for victory checks");
    session
}

fn after_victory_commands(trial: Trial) -> Commands {
    Commands {
        trial,
        money: 100,
        tp: 0,
        casts: Vec::new(),
        saw_sleep: false,
        saw_crash: false,
        saw_brose: false,
        rounds: 0,
        crashes: 0,
        current: None,
    }
}

fn camp_member(camp: &mut CampView, id: u8) -> &mut CampCharacter {
    camp.snapshot
        .party
        .iter_mut()
        .find(|member| member.id == id)
        .expect("camp member")
}

fn after_victory_err(cmd: &mut Commands, rt: &Runtime, camp: &CampView, want: &str) {
    let got = cmd.after_victory(rt, camp).unwrap_err();
    assert!(got.contains(want), "expected `{want}` in `{got}`");
}

#[test]
fn after_victory_checks_rimit_sleep_cast_tp_and_reward() {
    let session = victory_session(Trial::Rimit, |_| {});
    let rt = session.runtime();
    let camp = session.camp_view().unwrap().clone();
    let happy = || {
        let mut cmd = after_victory_commands(Trial::Rimit);
        cmd.tp = 20;
        cmd.saw_sleep = true;
        cmd.casts = vec![23];
        cmd
    };

    let mut ok = happy();
    assert_eq!(
        ok.after_victory(rt, &camp).unwrap(),
        rec("after-RIMIT-victory", 20)
    );

    let mut wrong_reward = happy();
    wrong_reward.money = 99;
    after_victory_err(
        &mut wrong_reward,
        rt,
        &camp,
        "wrong victory reward for formation 8A",
    );

    let mut no_sleep = happy();
    no_sleep.saw_sleep = false;
    after_victory_err(
        &mut no_sleep,
        rt,
        &camp,
        "missing RIMIT, enemy sleep or paid TP",
    );

    let mut wrong_cast = happy();
    wrong_cast.casts = vec![24];
    after_victory_err(
        &mut wrong_cast,
        rt,
        &camp,
        "missing RIMIT, enemy sleep or paid TP",
    );

    let mut wrong_tp_camp = camp.clone();
    camp_member(&mut wrong_tp_camp, 8).current_tp = 9;
    let mut wrong_tp = happy();
    after_victory_err(
        &mut wrong_tp,
        rt,
        &wrong_tp_camp,
        "missing RIMIT, enemy sleep or paid TP",
    );
}

#[test]
fn after_victory_checks_recovery_casts_tp_and_exit_status() {
    let session = victory_session(Trial::Recovery, |_| {});
    let rt = session.runtime();
    let camp = session.camp_view().unwrap().clone();
    let happy = || {
        let mut cmd = after_victory_commands(Trial::Recovery);
        cmd.tp = 60;
        cmd.casts = vec![34, 35, 36, 37];
        cmd
    };
    let mismatch = "recovery, paid TP or battle exit status mismatch";

    let mut ok = happy();
    assert_eq!(
        ok.after_victory(rt, &camp).unwrap(),
        rec("recovered-party", 20)
    );

    let mut wrong_cast = happy();
    wrong_cast.casts = vec![34, 35, 36];
    after_victory_err(&mut wrong_cast, rt, &camp, mismatch);

    let mut wrong_tp_camp = camp.clone();
    camp_member(&mut wrong_tp_camp, 8).current_tp = 6;
    let mut wrong_tp = happy();
    after_victory_err(&mut wrong_tp, rt, &wrong_tp_camp, mismatch);

    let mut chaz_status = camp.clone();
    camp_member(&mut chaz_status, 0).status = status::POISONED;
    let mut cmd = happy();
    after_victory_err(&mut cmd, rt, &chaz_status, mismatch);

    let mut hahn_status = camp.clone();
    camp_member(&mut hahn_status, 2).status = status::POISONED;
    let mut cmd = happy();
    after_victory_err(&mut cmd, rt, &hahn_status, mismatch);

    let mut hahn_dead = camp.clone();
    camp_member(&mut hahn_dead, 2).current_hp = 0;
    let mut cmd = happy();
    after_victory_err(&mut cmd, rt, &hahn_dead, mismatch);
}

#[test]
fn after_victory_checks_death_flags_party_tp_and_spent_uses() {
    let session = victory_session(Trial::Death, |_| {});
    let rt = session.runtime();
    let camp = session.camp_view().unwrap().clone();
    let happy = || {
        let mut cmd = after_victory_commands(Trial::Death);
        cmd.saw_crash = true;
        cmd.saw_brose = true;
        cmd.crashes = 2;
        cmd
    };
    let mismatch = "CRASH, BROSE or spent resources mismatch";

    let mut ok = happy();
    assert_eq!(ok.after_victory(rt, &camp).unwrap(), rec("spent-uses", 20));

    let mut no_crash = happy();
    no_crash.saw_crash = false;
    after_victory_err(&mut no_crash, rt, &camp, mismatch);

    let mut no_brose = happy();
    no_brose.saw_brose = false;
    after_victory_err(&mut no_brose, rt, &camp, mismatch);

    let mut two_members = camp.clone();
    let extra = two_members.snapshot.party[0].clone();
    two_members.snapshot.party.push(extra);
    let mut cmd = happy();
    after_victory_err(&mut cmd, rt, &two_members, mismatch);

    let mut wrong_tp = camp.clone();
    camp_member(&mut wrong_tp, 4).current_tp = 5;
    let mut cmd = happy();
    after_victory_err(&mut cmd, rt, &wrong_tp, mismatch);

    let wrong_uses_session = victory_session(Trial::Death, |game| {
        game.roster_mut()
            .get_mut(CharId(4))
            .unwrap()
            .curr_skill_uses[0] = 4;
    });
    let wrong_uses_rt = wrong_uses_session.runtime();
    let wrong_uses_camp = wrong_uses_session.camp_view().unwrap().clone();
    let mut cmd = happy();
    after_victory_err(&mut cmd, wrong_uses_rt, &wrong_uses_camp, mismatch);
}
