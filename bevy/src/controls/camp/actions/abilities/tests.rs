use super::super::super::Run;
use super::{Action::*, Button::*, MenuPage::*, *};
use psiv_runtime::{PartyStatus, SkillEntry, TargetKind, TechniqueEntry};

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
