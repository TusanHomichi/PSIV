//! The endgame fixtures: forced captures of the abilities after the Air Castle.

use std::process::ExitCode;

use serde_json::{Value, json};

use super::forced_cases::{Case, FIXTURE_ROOT_REL, defend, round_with_defend, run_cases};
use crate::host_binary::repo_root;
use crate::paths::join_rel;

/// Repository-relative fixture output directory for `endgame`.
pub const FIXTURES_REL: &str = "rust/psiv-core/src/battle/replay_fixtures/endgame";

fn enduring() -> Value {
    json!({
        "hp": 999, "max_hp": 999, "agility": 1,
        "defence": 999, "mental_defence": 999
    })
}

fn def_all() -> Value {
    Value::Object(defend(&[1, 2, 3]))
}

fn chaz(target: i64, attack: i64, rounds: usize, then_defend: bool) -> Value {
    let mut swing_map = serde_json::Map::new();
    swing_map.insert(
        "2".to_owned(),
        json!({ "command": "attack", "target": target }),
    );
    let swing = round_with_defend(swing_map, &[1, 3]);
    let mut seq = vec![swing; rounds];
    if then_defend {
        seq.push(def_all());
    }
    json!({
        "defaults": { "hp": 999, "max_hp": 999, "agility": 1 },
        "party": { "2": { "attack": attack, "dexterity": 120 } },
        "rounds": seq,
    })
}

fn first_strike(target: i64) -> Value {
    let mut swing_map = serde_json::Map::new();
    swing_map.insert(
        "2".to_owned(),
        json!({ "command": "attack", "target": target }),
    );
    json!({
        "defaults": { "hp": 999, "max_hp": 999, "agility": 120 },
        "party": { "2": { "attack": 540, "dexterity": 120 } },
        "rounds": [round_with_defend(swing_map, &[1, 3]), def_all()],
    })
}

fn foi(target: i64, rounds: usize) -> Value {
    let mut cast_map = serde_json::Map::new();
    cast_map.insert(
        "1".to_owned(),
        json!({ "command": "technique", "id": 1, "target": target }),
    );
    let cast = round_with_defend(cast_map, &[2, 3]);
    let mut seq = vec![cast; rounds];
    seq.push(def_all());
    json!({
        "defaults": { "hp": 999, "max_hp": 999, "agility": 1 },
        "rounds": seq,
    })
}

fn formation_case(
    name: &str,
    note: &str,
    ability: Option<i64>,
    rounds: i64,
    formation: i64,
) -> Case {
    let mut c = Case::new(name, note, ability, rounds);
    c.formation = Some(formation);
    c
}

fn event_case(name: &str, note: &str, ability: Option<i64>, rounds: i64, event: i64) -> Case {
    let mut c = Case::new(name, note, ability, rounds);
    c.event = Some(event);
    c
}

/// Every case in the endgame capture recipe.
#[must_use]
pub fn cases() -> Vec<Case> {
    let all_attack = json!([{
        "1": { "command": "attack", "target": -1 },
        "2": { "command": "attack", "target": 6 },
        "3": { "command": "attack", "target": 6 },
    }]);

    let mut out = Vec::new();

    let mut c = formation_case(
        "lightning",
        "LIGHTNING: two Sweeper (Weapon Plant)",
        Some(0x05),
        5,
        0x151,
    );
    c.also = vec![0x04];
    out.push(c);

    out.push(formation_case(
        "motrcannon",
        "MOTRCANNON: three Servant (Weapon Plant)",
        Some(0x09),
        6,
        0x154,
    ));
    out.push(formation_case(
        "micromissl_lifedeletr",
        "MICROMISSL: two LifeDeletr (Vahal Fort)",
        Some(0x0E),
        6,
        0x1A6,
    ));
    out.push(formation_case(
        "micromissl_drager",
        "MICROMISSL: two DragerDuel (Climate Center)",
        Some(0x0E),
        6,
        0x13F,
    ));

    let mut c = formation_case(
        "flamlaunch",
        "FLAMLAUNCH and MICROMISSL: two JurafaDuel (Vahal Fort)",
        Some(0x0F),
        6,
        0x1A8,
    );
    c.also = vec![0x0E];
    out.push(c);

    out.push(formation_case(
        "flash",
        "FLASH: three StarDrone (Weapon Plant)",
        Some(0x16),
        6,
        0x158,
    ));
    out.push(formation_case(
        "poisonmist_newt",
        "POISONMIST: three FlameNewt (Island Cave)",
        Some(0x24),
        6,
        0x199,
    ));
    out.push(formation_case(
        "strnglight",
        "STRNGLIGHT: three Shrieker (Island Cave)",
        Some(0x36),
        6,
        0x19C,
    ));

    let mut c = formation_case(
        "twinarms",
        "BLADESHINE and HAKEN BOLT: two TwinArms",
        Some(0x3C),
        6,
        0x1C9,
    );
    c.also = vec![0x3D];
    out.push(c);

    let mut c = formation_case(
        "soldrfiend",
        "BLADESHINE and HAKEN BOLT: two SoldrFiend (The Edge)",
        Some(0x3C),
        6,
        0x1E2,
    );
    c.also = vec![0x3D];
    out.push(c);

    out.push(formation_case(
        "kingsaber",
        "RAY-SPEAR: three KingSaber",
        Some(0x42),
        6,
        0x183,
    ));

    let mut c = formation_case(
        "darkrider",
        "RAY-SPEAR and THROWLANCR: three DarkRider (The Edge)",
        Some(0x43),
        6,
        0x1E5,
    );
    c.also = vec![0x42];
    out.push(c);

    out.push(formation_case(
        "darkwitch",
        "GIFOI: three DarkWitch",
        Some(0x48),
        6,
        0x1CC,
    ));
    out.push(formation_case(
        "ghoul",
        "BAD SMELL: four Ghoul (Garuberk Tower)",
        Some(0x50),
        6,
        0x186,
    ));
    out.push(formation_case(
        "chaossorcr",
        "TANDLE: two ChaosSorcr",
        Some(0x52),
        6,
        0x171,
    ));

    let mut c = formation_case(
        "illusionst",
        "MINDBLST and TANDLE: three Illusionst",
        Some(0x51),
        6,
        0x1BE,
    );
    c.also = vec![0x52];
    out.push(c);

    out.push(formation_case(
        "imagiomage",
        "LEGEON: two ImagioMage (The Edge)",
        Some(0x55),
        6,
        0x1EA,
    ));

    let mut c = formation_case(
        "radhin",
        "SHIFT, SANER, SEALS and DEBAN: four Radhin",
        Some(0x26),
        6,
        0x189,
    );
    c.also = vec![0x27, 0x29, 0x2D];
    out.push(c);

    out.push(formation_case(
        "culabellr",
        "LGHTBREATH: two CulaBellr (Rykros)",
        Some(0x58),
        6,
        0x1C0,
    ));
    out.push(formation_case(
        "lefawgan",
        "TANDIL: three LeFawGan",
        Some(0x5D),
        6,
        0x1C3,
    ));

    let mut c = formation_case(
        "lefawgan_gifoi",
        "GIFOI: three LeFawGan",
        Some(0x48),
        8,
        0x1C3,
    );
    c.delay = 1;
    c.script = Some(json!({ "defaults": enduring(), "rounds": [def_all()] }));
    out.push(c);

    out.push(formation_case(
        "gilefarg",
        "TANDIL: three GiLeFarg (The Edge)",
        Some(0x5D),
        8,
        0x1EE,
    ));
    out.push(formation_case(
        "railgun",
        "RAIL-GUN: two GunnerBit (Plate System)",
        Some(0x03),
        4,
        0xE8,
    ));
    out.push(formation_case(
        "cyanicbomb",
        "CYANICBOMB: two VopalSphre after the party's swings",
        Some(0x1A),
        6,
        0x1A9,
    ));

    let mut c = formation_case(
        "twin_claw_silvalt",
        "TWIN CLAW: Silvalt at half HP",
        Some(0x0A),
        6,
        0x155,
    );
    c.script = Some(chaz(6, 150, 6, false));
    out.push(c);

    let mut c = formation_case(
        "twin_claw_goldine",
        "TWIN CLAW: Goldine at half HP",
        Some(0x0A),
        6,
        0x1A3,
    );
    c.script = Some(chaz(6, 170, 6, false));
    out.push(c);

    let mut c = formation_case(
        "fission3",
        "FISSION: FractOoze at half HP becomes four JR.OOZE",
        Some(0x1B),
        6,
        0x197,
    );
    c.script = Some(chaz(6, 450, 3, true));
    out.push(c);

    let mut c = formation_case(
        "supersonic_alone",
        "SUPERSONIC: the BlindHeads left alone",
        Some(0x23),
        4,
        0x1DA,
    );
    c.script = Some(first_strike(7));
    out.push(c);

    let mut c = formation_case(
        "darkmaraud_shift",
        "DORAN on its ambush, SHIFT at half HP: DarkMaraud",
        Some(0x26),
        5,
        0x17C,
    );
    c.also = vec![0x28];
    c.script = Some(chaz(6, 270, 2, true));
    out.push(c);

    let mut c = formation_case(
        "deathbearr",
        "SEALS after a FOI, then SHIFT alone: DeathBearr",
        Some(0x29),
        4,
        0x1B8,
    );
    c.also = vec![0x26];
    c.script = Some(foi(6, 1));
    out.push(c);

    let mut c = formation_case(
        "chaosbrngr",
        "RIMIT on its ambush, SEALS after a FOI, SHIFT at half HP: ChaosBrngr",
        Some(0x29),
        5,
        0x1DC,
    );
    c.also = vec![0x26, 0x2A];
    c.delay = 1;
    let mut r1 = serde_json::Map::new();
    r1.insert(
        "1".to_owned(),
        json!({ "command": "technique", "id": 1, "target": 6 }),
    );
    r1.insert("2".to_owned(), json!({ "command": "attack", "target": 6 }));
    c.script = Some(json!({
        "defaults": { "hp": 999, "max_hp": 999, "agility": 1 },
        "party": { "2": { "attack": 350, "dexterity": 120 } },
        "rounds": [round_with_defend(r1, &[3]), def_all()],
    }));
    out.push(c);

    let mut c = formation_case(
        "bloodsaber_shift",
        "SHIFT: the BloodSaber left alone",
        Some(0x26),
        4,
        0x1C6,
    );
    c.script = Some(first_strike(7));
    out.push(c);

    let mut c = formation_case(
        "soldrfiend_gires",
        "GIRES: SoldrFiend heals itself at half HP",
        Some(0x3E),
        6,
        0x1E1,
    );
    c.script = Some(chaz(6, 220, 2, true));
    out.push(c);

    let mut c = formation_case(
        "infantworm",
        "NOTHING: the InfantWorm left alone becomes a SandWorm",
        Some(0x41),
        4,
        0x3C,
    );
    c.seated = Some(80);
    c.script = Some(chaz(7, 150, 1, true));
    out.push(c);

    let mut c = formation_case(
        "darkwitch_gisar",
        "GISAR: two DarkWitch, one at half HP",
        Some(0x49),
        5,
        0x1CB,
    );
    c.script = Some(chaz(6, 120, 2, true));
    out.push(c);

    let mut c = formation_case(
        "techmaster_sar",
        "SAR: two TechMaster, one at half HP",
        Some(0x46),
        5,
        0x110,
    );
    c.script = Some(chaz(6, 70, 2, true));
    out.push(c);

    let mut c = formation_case(
        "radhin_gisar",
        "GISAR: two Radhin, one at half HP",
        Some(0x49),
        5,
        0x187,
    );
    c.script = Some(chaz(6, 150, 2, true));
    out.push(c);

    let mut c = formation_case(
        "dthspell_illusionst",
        "DTHSPELL: one Illusionst",
        Some(0x4E),
        8,
        0x1BC,
    );
    c.script = Some(json!({ "defaults": enduring(), "rounds": [def_all()] }));
    out.push(c);

    let mut c = formation_case(
        "dthspell_imagiomage",
        "DTHSPELL: one ImagioMage",
        Some(0x4E),
        8,
        0x1E9,
    );
    c.delay = 1;
    c.script = Some(json!({ "defaults": enduring(), "rounds": [def_all()] }));
    out.push(c);

    let mut c = formation_case(
        "spark",
        "SPARK: Browren486 after a FOI, Wren the one android",
        Some(0x1E),
        4,
        0x1AC,
    );
    let mut s = foi(6, 3);
    s.as_object_mut()
        .unwrap()
        .insert("characters".to_owned(), json!([1, 7, 0]));
    c.script = Some(s);
    out.push(c);

    let mut c = formation_case(
        "spark_two",
        "SPARK: Browren486 after a FOI, Wren and Demi",
        Some(0x1E),
        4,
        0x1AC,
    );
    let mut s = foi(6, 3);
    s.as_object_mut()
        .unwrap()
        .insert("characters".to_owned(), json!([1, 7, 6]));
    c.script = Some(s);
    out.push(c);

    let mut c = formation_case(
        "combine_workerpods",
        "COMBINE: the ArthroPod and Wiredine left alone",
        Some(0x0C),
        4,
        0x149,
    );
    c.script = Some(chaz(8, 400, 1, true));
    out.push(c);

    let mut c = formation_case(
        "combine_wiredine",
        "COMBINE: the Wiredine left beside one ArthroPod",
        Some(0x0D),
        4,
        0x149,
    );
    c.script = Some(chaz(6, 400, 1, true));
    out.push(c);

    let mut c = formation_case(
        "deathbearr_saner",
        "SANER: DeathBearr at half HP swings instead",
        None,
        6,
        0x1B8,
    );
    c.script = Some(chaz(6, 330, 2, true));
    out.push(c);

    out.push(event_case(
        "trees",
        "The carnivorous trees: the latch's first action",
        None,
        3,
        10,
    ));

    let mut c = event_case(
        "ryre",
        "Ryre, the Anger Tower's guardian: its ability-0 swing",
        None,
        3,
        24,
    );
    c.script = Some(json!({ "defaults": enduring(), "rounds": [def_all()] }));
    out.push(c);

    let mut c = event_case(
        "dark_force_3",
        "Dark Force 3: SHADOWBIND and MINDBLST",
        Some(0x4B),
        20,
        18,
    );
    c.also = vec![0x51];
    c.script = Some(json!({ "defaults": enduring(), "rounds": [def_all()] }));
    out.push(c);

    let mut c = event_case(
        "de_vars",
        "De Vars: DISRUPTARM after a FOI",
        Some(0x59),
        4,
        22,
    );
    let mut s = foi(6, 4);
    s.as_object_mut()
        .unwrap()
        .insert("defaults".to_owned(), enduring());
    c.script = Some(s);
    out.push(c);

    let mut c = event_case("sa_lews_tandle", "Sa Lews: TANDLE", Some(0x52), 10, 23);
    c.script = Some(json!({ "defaults": enduring(), "rounds": [def_all()] }));
    out.push(c);

    let mut c = event_case(
        "sa_lews",
        "Sa Lews: LEGEON after a swing",
        Some(0x55),
        6,
        23,
    );
    let mut atk = serde_json::Map::new();
    atk.insert("2".to_owned(), json!({ "command": "attack", "target": 6 }));
    c.script = Some(json!({
        "defaults": enduring(),
        "party": { "2": { "dexterity": 120 } },
        "rounds": [round_with_defend(atk, &[1, 3])],
    }));
    out.push(c);

    let mut c = event_case("re_faze", "Re Faze: MEGID", Some(0x5E), 3, 25);
    c.script = Some(json!({ "defaults": enduring(), "rounds": [def_all()] }));
    out.push(c);

    let mut c = event_case(
        "profound_darkness_slow",
        "Profound Darkness, slowly: ANOTHRGATE and CANCELING",
        Some(0x61),
        60,
        26,
    );
    c.also = vec![0x69];
    c.repeats = 6000;
    c.script = Some(json!({
        "defaults": {
            "hp": 999, "max_hp": 999, "agility": 1,
            "defence": 999, "mental_defence": 999,
            "attack": 120, "dexterity": 120
        },
        "rounds": all_attack,
    }));
    out.push(c);

    let mut c = event_case(
        "profound_darkness_long",
        "Profound Darkness: RAY BREATH",
        Some(0x22),
        40,
        26,
    );
    c.repeats = 2400;
    c.script = Some(json!({
        "defaults": {
            "hp": 999, "max_hp": 999, "agility": 1,
            "defence": 999, "mental_defence": 999,
            "attack": 200, "dexterity": 120
        },
        "rounds": all_attack,
    }));
    out.push(c);

    let mut c = event_case(
        "profound_darkness",
        "Profound Darkness: the rise, both form changes, MEGID first",
        Some(0x5E),
        16,
        26,
    );
    c.also = vec![0x21, 0x64, 0x65, 0x30, 0x4C];
    c.script = Some(json!({
        "defaults": {
            "hp": 999, "max_hp": 999, "agility": 1,
            "defence": 999, "mental_defence": 999,
            "attack": 500, "dexterity": 120
        },
        "rounds": all_attack,
    }));
    out.push(c);

    out
}

/// CLI entry point for `psiv-oracle sweep endgame`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let root = repo_root();
    let list = cases();
    run_cases(
        &list,
        &join_rel(&root, FIXTURE_ROOT_REL).join("endgame"),
        &join_rel(&root, "build/a6-captures"),
        "The endgame fixtures: forced captures of the abilities after the Air Castle.",
        args,
    )
}
