//! Certified presentation pair table, clone environments, and pair selection.
//!
//! Each entry pairs a deterministic native Bevy capture (fixed by its clone
//! environment and shot tick) with a SHA-256-pinned GPGX oracle frame and, when
//! regenerable, its tape recipe. The opening hashes were pinned from the local
//! frames on 2026-10-01 (the 2026-08-17 certification recorded no hash for
//! them); the others are the hashes recorded in
//! `docs/scenes/SCENE_PRESENTATION.md` and `oracle/README.md`.

use std::collections::BTreeSet;

use super::recipes::{
    TAPE_07_ENTRY, TAPE_07_PREEMPTIVE, TAPE_27, TAPE_28, TAPE_32, TAPE_32_STATUS, TAPE_32_STATUS_2,
    TAPE_33, TAPE_34, TAPE_35, TAPE_36, TAPE_36_CLOSE, TAPE_36_CLOSE_TOWNS, TAPE_36_MESSAGE,
    TAPE_37, TAPE_38, TAPE_38_LOOP, TAPE_38_TONE, TAPE_42, TAPE_43, TAPE_43_PORTRAIT, TAPE_43_TONE,
    TAPE_44, TAPE_45, TAPE_45_BAND, TAPE_45_ENTRY, TAPE_45_OPTIONS, TAPE_45_PORTRAIT,
    TAPE_45_PORTRAIT_COVERED, TAPE_45_PRESS, TAPE_45_SWEEP, TAPE_45_WINDOW_COVERED, TAPE_46,
};
use super::types::{Pair, validate_pairs};

pub(super) const TITLE_ENV: &[(&str, &str)] = &[("PSIV_DEBUG_TITLE_SHOT", "1")];

/// Dialogue harness variables shared by retail-paced cutscene fixtures.
pub const SCENE_ENV: &[(&str, &str)] = &[
    ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
    ("PSIV_DEBUG_RETAIL_PACE", "1"),
];

/// Opening clone environment: starts through the title's real START
/// (`Runtime::new_game` then `Event_GameStart`), never a hand-built event
/// fixture (#44).
pub const OPENING_ENV: &[(&str, &str)] = &[
    ("PSIV_DEBUG_TITLE_SHOT", "1"),
    ("PSIV_DEBUG_TITLE_AUTOSTART", "1"),
    ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
    ("PSIV_DEBUG_RETAIL_PACE", "1"),
];

/// `Cutscene_Ending`'s windows run `RunText3` (#645): they page and close on
/// their own clock and read no press, so its pairs run with no dialogue harness.
pub const ENDING_ENV: &[(&str, &str)] = &[("PSIV_DEBUG_EVENT", "0x8021")];

/// Isolated #724 preemptive battle banner fixture environment.
pub const PREEMPTIVE_ENV: &[(&str, &str)] = &[
    ("PSIV_DEBUG_BATTLE_WINDOW", "preemptive"),
    ("PSIV_DEBUG_BATTLE_PHASE", "2"),
];

const MEETING_RIKA_ENV: &[(&str, &str)] = &[
    ("PSIV_DEBUG_EVENT", "0x8007"),
    ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
    ("PSIV_DEBUG_RETAIL_PACE", "1"),
];
const ANGER_TOWER_ENV: &[(&str, &str)] = &[
    ("PSIV_DEBUG_EVENT", "0x99"),
    ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
    ("PSIV_DEBUG_RETAIL_PACE", "1"),
];
const BATTLE_ATTACK_ENV: &[(&str, &str)] = &[
    ("PSIV_DEBUG_BATTLE_WINDOW", "top,timeline=attack"),
    ("PSIV_DEBUG_BATTLE_PHASE", "419"),
];
const TELEPIPE_CLOSE_ENV: &[(&str, &str)] = &[("PSIV_DEBUG_CAMP", "telepipe-close")];
const RECOVERY_ENV: &[(&str, &str)] = &[
    ("PSIV_DEBUG_EVENT", "0x21"),
    ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
    ("PSIV_DEBUG_RETAIL_PACE", "1"),
];
const RYKROS_ENV: &[(&str, &str)] = &[
    ("PSIV_DEBUG_EVENT", "0x801b"),
    ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
    ("PSIV_DEBUG_RETAIL_PACE", "1"),
];
const ZIO_BARRIER_ENV: &[(&str, &str)] = &[
    ("PSIV_DEBUG_EVENT", "0x30"),
    ("PSIV_DEBUG_EVENT_FRAME", "42"),
    ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
    ("PSIV_DEBUG_RETAIL_PACE", "1"),
];
const EVENT_BATTLE_ENV: &[(&str, &str)] = &[
    ("PSIV_DEBUG_EVENT", "0x7D"),
    ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
    ("PSIV_DEBUG_RETAIL_PACE", "1"),
];
const ENCOUNTER_ENTRY_ENV: &[(&str, &str)] = &[("PSIV_DEBUG_ENCOUNTER_ENTRY", "0x8A")];
const ECLIPSE_TORCH_ENV: &[(&str, &str)] = &[
    ("PSIV_DEBUG_EVENT", "0x47"),
    ("PSIV_DEBUG_EVENT_FRAME", "35"),
    ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
    ("PSIV_DEBUG_RETAIL_PACE", "1"),
];

/// Every certified presentation pair, in exact table order.
pub const PAIRS: &[Pair<'static>] = &[
    Pair {
        name: "opening-p1",
        env: OPENING_ENV,
        tick: 3550,
        oracle_frame: "oracle/frames/opening/frame_4000.png",
        oracle_sha256: "4df2ef0f63697bdb0cb7be6bd80c6e23a6ac91942e150b0763ea0d865b890455",
        recipe: Some(&TAPE_27),
    },
    Pair {
        name: "opening-p2",
        env: OPENING_ENV,
        tick: 4550,
        oracle_frame: "oracle/frames/opening/frame_5200.png",
        oracle_sha256: "d80b93dbd866e990b611ee358380622531d007d9b9b3873d58318225182e2b74",
        recipe: Some(&TAPE_27),
    },
    // The first page complete, its arrow up: the #667 sweep matches
    // 194-198 after its leading `$F2` panel wait, portrait lag (#625), and
    // the scene's 31 `InitVRAMAndCRAM`/`Pal_FadeIn` frames (#637).
    Pair {
        name: "meeting-rika",
        env: MEETING_RIKA_ENV,
        tick: 195,
        oracle_frame: "build/certify/oracle/meeting-rika/frame_7250.png",
        oracle_sha256: "d8fc26ae6987e416ee75c02cd10ea4975e9be22485b8feeda84161aa489888c9",
        recipe: Some(&TAPE_28),
    },
    // The barrier's tone at saturation: every line but the held one white
    // (the native tone runs ticks 76-115, white from about 96).
    Pair {
        name: "anger-tower-barrier",
        env: ANGER_TOWER_ENV,
        tick: 108,
        oracle_frame: "build/certify/oracle/anger-tower-barrier/frame_7384.png",
        oracle_sha256: "93f08b3d8a7078ff98a735ecf835fbded1d36c8ab6a38c4c54aa48038dd0dd59",
        recipe: Some(&TAPE_37),
    },
    // The ending's panels and window over map $13's camera, which is not
    // (0,0): the pair that places the scene layers at any camera position.
    // The #667 sweep matches 1680-1762 before the break, and again 1799-1805
    // on its restore. The chosen tick is inside the pre-break plateau.
    Pair {
        name: "ending-elsydeon",
        env: ENDING_ENV,
        tick: 1744,
        oracle_frame: "build/certify/oracle/ending-elsydeon/frame_8930.png",
        oracle_sha256: "8df256f388e10fedfd36aaf0a63108f5bebd33cf85759841e406adbe2df3d2fb",
        recipe: Some(&TAPE_38),
    },
    // The break's peak matches 1779-1782, eight ticks later with the preceding
    // inline actions' VInts. Use an interior tick of the measured plateau.
    Pair {
        name: "ending-elsydeon-tone",
        env: ENDING_ENV,
        tick: 1780,
        oracle_frame: "build/certify/oracle/ending-elsydeon-tone/frame_8984.png",
        oracle_sha256: "e64b98901e98adcc17acb624adb30b077f27c6305453936ffa9d51209ab38f90",
        recipe: Some(&TAPE_38_TONE),
    },
    // The first 60-frame tone loop (`$078F9C`): before, its fourth step and
    // its white endpoint, one tape-38 run (TAPE_38_LOOP).
    Pair {
        name: "ending-tone-loop-before",
        env: ENDING_ENV,
        tick: 2657,
        oracle_frame: "build/certify/oracle/ending-tone-loop/frame_9893.png",
        oracle_sha256: "b2512c571239ffe7bf6852952290103e9027d28970d77758b5cb2f02d18b5f05",
        recipe: Some(&TAPE_38_LOOP),
    },
    Pair {
        name: "ending-tone-loop-rise",
        env: ENDING_ENV,
        tick: 2674,
        oracle_frame: "build/certify/oracle/ending-tone-loop/frame_9910.png",
        oracle_sha256: "418a345a06ea86d18d4ffb8c8b0e8fc96937aaa40ba2b29122b2381b7d2c8621",
        recipe: Some(&TAPE_38_LOOP),
    },
    Pair {
        name: "ending-tone-loop-white",
        env: ENDING_ENV,
        tick: 2714,
        oracle_frame: "build/certify/oracle/ending-tone-loop/frame_9950.png",
        oracle_sha256: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        recipe: Some(&TAPE_38_LOOP),
    },
    Pair {
        name: "title",
        env: TITLE_ENV,
        tick: 480,
        oracle_frame: "oracle/frames/title/frame_450.png",
        oracle_sha256: "8cebd30d62a7b5b0c3ad634ec6efc5ab6ab62e088d6166835d447c843df18c10",
        recipe: None,
    },
    Pair {
        name: "battle-0x88",
        env: &[("PSIV_DEBUG_BATTLE", "0x88")],
        tick: 200,
        oracle_frame: "oracle/frames/frame_25000.png",
        oracle_sha256: "761fb241a2360d222fdf1538be1af89b7bfb9cd09376a6157733fd8f71e773c4",
        recipe: None,
    },
    Pair {
        name: "camp-root",
        env: &[("PSIV_DEBUG_CAMP", "1")],
        tick: 60,
        oracle_frame: "oracle/frames/frame_7675.png",
        oracle_sha256: "9bf283d9f48b4c0d959eb297ca0b1a997b62f227385ec25cae921e078ceaeca0",
        recipe: None,
    },
    // Sleep, paralysis and the seal on the status strip: the pane icons and
    // inks come from `Battle_DrawCommandIcons`; the seal draws nothing. Blink
    // seed 3/1 reads (17, 0) at tick 200, the oracle's $FFFF41D2/$FFFF41D4 at
    // frame 25000; overlay phase 5568 puts the enemy clock where the
    // oracle's Enemy_Sprites words say it is (`docs/battle/BATTLE_COMMAND_UI.md`).
    Pair {
        name: "battle-status",
        env: &[
            (
                "PSIV_DEBUG_BATTLE_WINDOW",
                "top,blink=3/1,status=2/8,status=1/2,status=3/16",
            ),
            ("PSIV_DEBUG_BATTLE_PHASE", "5568"),
        ],
        tick: 200,
        oracle_frame: "build/certify/oracle/battle-status/frame_25000.png",
        oracle_sha256: "f2037c2e7875ab85125a6ce20f392646bdfadd36ad3f0e7aaf35e24a74956da0",
        recipe: Some(&TAPE_32_STATUS),
    },
    Pair {
        name: "battle-status-2",
        env: &[
            (
                "PSIV_DEBUG_BATTLE_WINDOW",
                "top,blink=3/1,status=2/1,status=1/4,status=3/24",
            ),
            ("PSIV_DEBUG_BATTLE_PHASE", "5568"),
        ],
        tick: 200,
        oracle_frame: "build/certify/oracle/battle-status-2/frame_25000.png",
        oracle_sha256: "3c0ac9db15083df8b18eb3b3458f91df6b9c76d19b7025782c80bd2a0392421c",
        recipe: Some(&TAPE_32_STATUS_2),
    },
    // The fused MetaSlug. The clone plays the real round (the party defends,
    // the slugs' turn is Fusion) and the shot lands where the MetaSlug's overlay
    // clock reads what the oracle's Enemy_Sprites words say at frame 25560:
    // every piece at (frame 0, timer 2), one tick before the video frame.
    // The Fusion's own frames (#64) seat the MetaSlug 80 frames into the
    // slugs' turn rather than 36, and the options come back 20 frames sooner
    // after the seat: tick 758 puts the overlay where 714 did, and the blink
    // seed 21/0 is the old phase 20 red-cursor frames earlier.
    Pair {
        name: "battle-fusion",
        env: &[
            ("PSIV_DEBUG_BATTLE_WINDOW", "top,round=defend,blink=21/0"),
            ("PSIV_DEBUG_BATTLE_FORMATION", "D2"),
            ("PSIV_DEBUG_BATTLE_MAP", "81"),
        ],
        tick: 758,
        oracle_frame: "build/certify/oracle/battle-fusion/frame_25560.png",
        oracle_sha256: "b10cb5aa7ce60c6c66eec714cab6de28d4ff85cad7f3a385aaa4cdc589ad8ef8",
        recipe: Some(&TAPE_33),
    },
    // Clone tick t pairs with tape-07-family oracle frame 24800 + t: the
    // battle fixtures start at tick 30 with the overlay clock seeded to 20
    // (the command-idle pair's pin: tick 200 is frame 25000).
    Pair {
        name: "battle-strip",
        env: &[
            ("PSIV_DEBUG_BATTLE_WINDOW", "strip,cursor=1,age=7"),
            ("PSIV_DEBUG_BATTLE_PHASE", "5567"),
        ],
        tick: 334,
        oracle_frame: "build/certify/oracle/battle-windows/frame_25134.png",
        oracle_sha256: "b148f45abf5b9e80c779d64b9a7e88fa8f545dd2fbb455aad2df41fd82f95bcb",
        recipe: Some(&TAPE_32),
    },
    // The blink seed (timer 14, phase 1) is solved so that the red cursor's
    // timers read what the oracle's RAM held at frame 25400 ($FFFF41D2 = 3,
    // $FFFF41D4 = 1) after the 571 frames the clone runs them.
    Pair {
        name: "battle-tech",
        env: &[
            ("PSIV_DEBUG_BATTLE_WINDOW", "tech,cursor=0,blink=14/1"),
            ("PSIV_DEBUG_BATTLE_PHASE", "5567"),
        ],
        tick: 600,
        oracle_frame: "build/certify/oracle/battle-windows/frame_25400.png",
        oracle_sha256: "7a6b67ab078e88db3ff9bbbe066a7e2e6070102ff352efc7fea039d16a66bcdc",
        recipe: Some(&TAPE_32),
    },
    // At tick 30 the fixture starts and drives Session once. Its three
    // 36-frame defend beats put attack age 0 in the render of tick 137.
    // capture_debug_shot reads the previous render: shot 138 is age 0,
    // so ages 1, 2 and 9 are shots 139, 140 and 147 respectively.
    Pair {
        name: "battle-attack-last-first-mapping",
        env: BATTLE_ATTACK_ENV,
        tick: 139,
        oracle_frame: "build/certify/oracle/battle-attack/frame_25370.png",
        oracle_sha256: "1a0dc03cd07f2971e151ee0674191e242a00166a560a091bd1beb244121001bd",
        recipe: Some(&TAPE_34),
    },
    Pair {
        name: "battle-attack-next-mapping",
        env: BATTLE_ATTACK_ENV,
        tick: 140,
        oracle_frame: "build/certify/oracle/battle-attack/frame_25371.png",
        oracle_sha256: "c63ec731c1283def9d3a31cdd345e312443c412b45f5c275807631f2ddca6a79",
        recipe: Some(&TAPE_34),
    },
    Pair {
        name: "battle-attack-strike",
        env: BATTLE_ATTACK_ENV,
        tick: 147,
        oracle_frame: "build/certify/oracle/battle-attack/frame_25378.png",
        oracle_sha256: "756579f187572b75b2c7167894ec20c5e3349b83216f713b58a6208e03a3e5b0",
        recipe: Some(&TAPE_34),
    },
    // The ship's destination menu at the Mota Spaceport: the cursor hidden, the
    // marker blink and the clone's runtime clock aligned so the frame is the
    // oracle's frame 7293. The pair is the menu's own draw (the planetary map,
    // both windows, the cursor boxes), certified at 0.000000.
    // After 12 Window_Draw frames, tick 101 still has full windows, cursor and
    // marker hidden (session_destination); retain the fixed oracle frame. It
    // was tick 70 before the scene's `InitVRAMAndCRAM` and `Pal_FadeIn` spent
    // their 31 frames (#637).
    Pair {
        name: "ship-menu",
        env: &[("PSIV_DEBUG_EVENT", "0x800D")],
        tick: 101,
        oracle_frame: "build/certify/oracle/ship-menu/frame_7293.png",
        oracle_sha256: "af4aaf169ea283c1784dad98822f02adcaa64684ccd3a5d037596df58f3300b8",
        recipe: Some(&TAPE_35),
    },
    // The TELEPIPE town list against tape 36, its window's region only (#128).
    Pair {
        name: "teleport-towns",
        env: &[("PSIV_DEBUG_CAMP", "telepipe")],
        tick: 60,
        oracle_frame: "build/certify/oracle/teleport-towns/frame_8090.png",
        oracle_sha256: "31176866ed7455c71d3126c9737798f74ddd85e3192ef5d919055fe833be2141",
        recipe: Some(&TAPE_36),
    },
    Pair {
        name: "teleport-message",
        env: &[("PSIV_DEBUG_CAMP", "telepipe-message")],
        tick: 60,
        oracle_frame: "build/certify/oracle/teleport-message/frame_8340.png",
        oracle_sha256: "654ca4af46c35ce3d428e8ae00d9e4f125c1484309b126f9e5f1edc6344bfccb",
        recipe: Some(&TAPE_36_MESSAGE),
    },
    // The fixture acknowledges at tick 30 (8355); the shot at tick 31 shows
    // the first step (8356), so tick 33 is the third.
    Pair {
        name: "teleport-close",
        env: TELEPIPE_CLOSE_ENV,
        tick: 33,
        oracle_frame: "build/certify/oracle/teleport-close/frame_8358.png",
        oracle_sha256: "3ebdba42970ec29494ef93a372381a97fd557b5ca707b21974291ddf64e48a2f",
        recipe: Some(&TAPE_36_CLOSE),
    },
    Pair {
        name: "teleport-close-towns",
        env: TELEPIPE_CLOSE_ENV,
        tick: 40,
        oracle_frame: "build/certify/oracle/teleport-close-towns/frame_8365.png",
        oracle_sha256: "28524733090391752cf562879b1fc59abfe4556ee94369a415edef289f7965c3",
        recipe: Some(&TAPE_36_CLOSE_TOWNS),
    },
    // The recovery tile's second flash at its peak: the native flashes run
    // from tick 30 in the cartridge's 4-frame steps, 78-81 the second peak.
    Pair {
        name: "recovery-flash",
        env: RECOVERY_ENV,
        tick: 78,
        oracle_frame: "build/certify/oracle/recovery-flash/frame_7246.png",
        oracle_sha256: "8cbf9084e55223ef8be0f2887c8e5724efc006ba8aaef6291bf927d5e15a7621",
        recipe: Some(&TAPE_42),
    },
    // The cycle's first three rows run ticks 1312-1333 against frames 8565-8586 once the
    // scene's portraits lag (#625), its first fades spend 31 frames (#637),
    // and its four explicit panel DMAs spend one frame each (#595):
    // 1327 is inside the third row.
    Pair {
        name: "rykros-palette-cycle",
        env: RYKROS_ENV,
        tick: 1327,
        oracle_frame: "build/certify/oracle/rykros-palette-cycle/frame_8580.png",
        oracle_sha256: "ecd5f339178c350b6a9e00a041571e64d0a16e14abea57f68f152f6d92c9f056",
        recipe: Some(&TAPE_43),
    },
    // Rykros's tone and its restore, one oracle run (TAPE_43_TONE): before,
    // a step up, a step back, and the restored frame.
    Pair {
        name: "rykros-tone-before",
        env: RYKROS_ENV,
        tick: 929,
        oracle_frame: "build/certify/oracle/rykros-tone/frame_8141.png",
        oracle_sha256: "42ec0fa013bd820be2e4c513d6132e994bd9b67945215d57df5416013e64557f",
        recipe: Some(&TAPE_43_TONE),
    },
    Pair {
        name: "rykros-tone-rise",
        env: RYKROS_ENV,
        tick: 945,
        oracle_frame: "build/certify/oracle/rykros-tone/frame_8157.png",
        oracle_sha256: "57b58484211d05edb01659c4b1ac37ecf0f26f4869ef3cd1952fb043036da7d4",
        recipe: Some(&TAPE_43_TONE),
    },
    Pair {
        name: "rykros-tone-restore",
        env: RYKROS_ENV,
        tick: 970,
        oracle_frame: "build/certify/oracle/rykros-tone/frame_8185.png",
        oracle_sha256: "8e741535209dcb16ad0c21d0df433366f5346b7a1e2cf518bba4f123b2a70a2d",
        recipe: Some(&TAPE_43_TONE),
    },
    Pair {
        name: "rykros-tone-after",
        env: RYKROS_ENV,
        tick: 989,
        oracle_frame: "build/certify/oracle/rykros-tone/frame_8201.png",
        oracle_sha256: "42ec0fa013bd820be2e4c513d6132e994bd9b67945215d57df5416013e64557f",
        recipe: Some(&TAPE_43_TONE),
    },
    Pair {
        name: "rykros-portrait",
        env: RYKROS_ENV,
        tick: 1004,
        oracle_frame: "build/certify/oracle/rykros-portrait/frame_8216.png",
        oracle_sha256: "23d700fb35f7b30e03f6a4ebc256dbd3a4463f54bc51963cbfb8da90ce9497e3",
        recipe: Some(&TAPE_43_PORTRAIT),
    },
    // Enter at tick 42 (41 pre-scene calls, 41 == 21 mod 20) so 57 in-scene
    // calls (after #784's 16-frame SetStepOffset(0)) reach age 98 == 78 mod 20 at 290.
    Pair {
        name: "zio-barrier-ramp",
        env: ZIO_BARRIER_ENV,
        tick: 290,
        oracle_frame: "build/certify/oracle/zio-barrier-ramp/frame_7462.png",
        oracle_sha256: "61d204e36a877cb9508e5da5218e9f21292a2d1f6924a6749bee8e1c15869e3f",
        recipe: Some(&TAPE_44),
    },
    // A `Retained` window's last page, typed by tick 509; its text returns
    // on 514 but its pixels remain beneath the entry band (#644, #665).
    Pair {
        name: "retained-window-page",
        env: EVENT_BATTLE_ENV,
        tick: 511,
        oracle_frame: "build/certify/oracle/retained-window-page/frame_7797.png",
        oracle_sha256: "00cd233b13851317267de94df08a237203ca1a6706622ce951b98a911aa8793c",
        recipe: Some(&TAPE_45),
    },
    Pair {
        name: "retained-window-press",
        env: EVENT_BATTLE_ENV,
        tick: 514,
        oracle_frame: "build/certify/oracle/event-battle-field/frame_7800.png",
        oracle_sha256: "00cd233b13851317267de94df08a237203ca1a6706622ce951b98a911aa8793c",
        recipe: Some(&TAPE_45_PRESS),
    },
    Pair {
        name: "retained-portrait-press",
        env: EVENT_BATTLE_ENV,
        tick: 514,
        oracle_frame: "build/certify/oracle/event-battle-field/frame_7800.png",
        oracle_sha256: "00cd233b13851317267de94df08a237203ca1a6706622ce951b98a911aa8793c",
        recipe: Some(&TAPE_45_PORTRAIT),
    },
    Pair {
        name: "event-battle-band-first",
        env: EVENT_BATTLE_ENV,
        tick: 515,
        oracle_frame: "build/certify/oracle/event-battle-field/frame_7801.png",
        oracle_sha256: "4a77ff48243155c12df9f89d5ea3e8d164e4ea11c47bf683bbe6ec1ae502b4a8",
        recipe: Some(&TAPE_45_BAND),
    },
    Pair {
        name: "event-battle-portrait-covered",
        env: EVENT_BATTLE_ENV,
        tick: 519,
        oracle_frame: "build/certify/oracle/event-battle-field/frame_7805.png",
        oracle_sha256: "554226177814da8089c9483faaf4ff625028d93497a719c4ebca286de088dc91",
        recipe: Some(&TAPE_45_PORTRAIT_COVERED),
    },
    Pair {
        name: "event-battle-window-covered",
        env: EVENT_BATTLE_ENV,
        tick: 526,
        oracle_frame: "build/certify/oracle/event-battle-field/frame_7812.png",
        oracle_sha256: "ac61aa29595ccdc8674f4a77637b073efc25413dba2c899c2b176aa1befb0a7e",
        recipe: Some(&TAPE_45_WINDOW_COVERED),
    },
    // The event battle's entry (#663): the first white frame (tick 527 still
    // shows the field), the hold, the fade's first step (570 is still white)
    // and its second level.
    Pair {
        name: "event-battle-white-first",
        env: EVENT_BATTLE_ENV,
        tick: 528,
        oracle_frame: "build/certify/oracle/event-battle-entry/frame_7814.png",
        oracle_sha256: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        recipe: Some(&TAPE_45_ENTRY),
    },
    Pair {
        name: "event-battle-white-hold",
        env: EVENT_BATTLE_ENV,
        tick: 554,
        oracle_frame: "build/certify/oracle/event-battle-entry/frame_7840.png",
        oracle_sha256: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        recipe: Some(&TAPE_45_ENTRY),
    },
    Pair {
        name: "event-battle-fade-first",
        env: EVENT_BATTLE_ENV,
        tick: 571,
        oracle_frame: "build/certify/oracle/event-battle-entry/frame_7857.png",
        oracle_sha256: "bc52c0c9edd58cefa3c17816ed999c5547513595e95883f4f07ee1a9bab483cb",
        recipe: Some(&TAPE_45_ENTRY),
    },
    Pair {
        name: "event-battle-fade-second",
        env: EVENT_BATTLE_ENV,
        tick: 573,
        oracle_frame: "build/certify/oracle/event-battle-entry/frame_7859.png",
        oracle_sha256: "b41153eced26db30461f1db7f8b027e4559f91c4ad5c70334d1c4935661d9a72",
        recipe: Some(&TAPE_45_ENTRY),
    },
    Pair {
        name: "event-battle-sweep",
        env: EVENT_BATTLE_ENV,
        tick: 577,
        oracle_frame: "build/certify/oracle/event-battle-sweep/frame_7863.png",
        oracle_sha256: "8cdf0748f98b37d5e19cadb7749da9f9e9c980fa2b73f80a09276ec668b62730",
        recipe: Some(&TAPE_45_SWEEP),
    },
    Pair {
        name: "event-battle-settled",
        env: EVENT_BATTLE_ENV,
        tick: 584,
        oracle_frame: "build/certify/oracle/event-battle-sweep/frame_7870.png",
        oracle_sha256: "e2007010945afd6b24948e3289dd2f0933ba026c9a5a9b074f4035b812e65c56",
        recipe: Some(&TAPE_45_SWEEP),
    },
    Pair {
        name: "event-battle-before-roll",
        env: EVENT_BATTLE_ENV,
        tick: 587,
        oracle_frame: "build/certify/oracle/event-battle-sweep/frame_7873.png",
        oracle_sha256: "e2007010945afd6b24948e3289dd2f0933ba026c9a5a9b074f4035b812e65c56",
        recipe: Some(&TAPE_45_SWEEP),
    },
    Pair {
        name: "battle-opening-name",
        env: EVENT_BATTLE_ENV,
        tick: 590,
        oracle_frame: "build/certify/oracle/battle-opening/frame_7876.png",
        oracle_sha256: "87735643050c8cf8a1b909f7929cc81b1878fdba0984d180bd6a763e302dc9d6",
        recipe: Some(&TAPE_45_OPTIONS),
    },
    Pair {
        name: "battle-opening-options",
        env: EVENT_BATTLE_ENV,
        tick: 605,
        oracle_frame: "build/certify/oracle/battle-opening/frame_7891.png",
        oracle_sha256: "c77a9d11d2bd215eaf568f02841ac6fba64f18381a84841e6e92cf619ed77216",
        recipe: Some(&TAPE_45_OPTIONS),
    },
    Pair {
        name: "encounter-white-first",
        env: ENCOUNTER_ENTRY_ENV,
        tick: 46,
        oracle_frame: "build/certify/oracle/encounter-entry/frame_24794.png",
        oracle_sha256: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        recipe: Some(&TAPE_07_ENTRY),
    },
    Pair {
        name: "encounter-white-hold",
        env: ENCOUNTER_ENTRY_ENV,
        tick: 62,
        oracle_frame: "build/certify/oracle/encounter-entry/frame_24810.png",
        oracle_sha256: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        recipe: Some(&TAPE_07_ENTRY),
    },
    Pair {
        name: "encounter-fade-first",
        env: ENCOUNTER_ENTRY_ENV,
        tick: 74,
        oracle_frame: "build/certify/oracle/encounter-entry/frame_24822.png",
        oracle_sha256: "bc52c0c9edd58cefa3c17816ed999c5547513595e95883f4f07ee1a9bab483cb",
        recipe: Some(&TAPE_07_ENTRY),
    },
    Pair {
        name: "encounter-fade-second",
        env: ENCOUNTER_ENTRY_ENV,
        tick: 76,
        oracle_frame: "build/certify/oracle/encounter-entry/frame_24824.png",
        oracle_sha256: "b41153eced26db30461f1db7f8b027e4559f91c4ad5c70334d1c4935661d9a72",
        recipe: Some(&TAPE_07_ENTRY),
    },
    // The Eclipse Torch's two white flashes and `$338/$3AF` object sequence
    // (TAPE_46, #593, #674, #675, #698): with the event entered at tick 35,
    // `Main_Frame_Count % 32` stays in lockstep with retail even across the
    // cartridge's 8 CPU-bound load/refresh frames (7439..7446, where
    // `Main_Frame_Count` holds at 6962). Ticks 159/200 sample the white
    // flashes; tick 243 samples object pass 1 (`$070430` + live `$08->$4B`
    // plane-B chunk copy); ticks 250..306 sample every group's mapping
    // transitions and exact 32/48/64 disappearance boundaries (each with its
    // preceding last-visible pass).
    Pair {
        name: "eclipse-torch-white",
        env: ECLIPSE_TORCH_ENV,
        tick: 159,
        oracle_frame: "build/certify/oracle/eclipse-torch-white/frame_7355.png",
        oracle_sha256: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        recipe: Some(&TAPE_46),
    },
    Pair {
        name: "eclipse-torch-white-2",
        env: ECLIPSE_TORCH_ENV,
        tick: 200,
        oracle_frame: "build/certify/oracle/eclipse-torch-white/frame_7396.png",
        oracle_sha256: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        recipe: Some(&TAPE_46),
    },
    Pair {
        name: "eclipse-torch-pass1",
        env: ECLIPSE_TORCH_ENV,
        tick: 243,
        oracle_frame: "build/certify/oracle/eclipse-torch-white/frame_7447.png",
        oracle_sha256: "30c674861913f249c374156af212ffa05a58fc23f7268e55beac34052b8e387f",
        recipe: Some(&TAPE_46),
    },
    Pair {
        name: "eclipse-torch-fast-m1",
        env: ECLIPSE_TORCH_ENV,
        tick: 250,
        oracle_frame: "build/certify/oracle/eclipse-torch-white/frame_7454.png",
        oracle_sha256: "180703abba493dc68906e46fbd641677698912315051c25e0bc408fb5f2772ce",
        recipe: Some(&TAPE_46),
    },
    Pair {
        name: "eclipse-torch-med-m1",
        env: ECLIPSE_TORCH_ENV,
        tick: 254,
        oracle_frame: "build/certify/oracle/eclipse-torch-white/frame_7458.png",
        oracle_sha256: "7b63edc33d07547582bcd47a8c4da89d0979c912ca3cceaeb7e8a58419b0970d",
        recipe: Some(&TAPE_46),
    },
    Pair {
        name: "eclipse-torch-slow-m1",
        env: ECLIPSE_TORCH_ENV,
        tick: 258,
        oracle_frame: "build/certify/oracle/eclipse-torch-white/frame_7462.png",
        oracle_sha256: "3255933b806adc73871dc89a3ae04dd297bb82f05817b40a646c1a8a3dc11d11",
        recipe: Some(&TAPE_46),
    },
    Pair {
        name: "eclipse-torch-fast-last",
        env: ECLIPSE_TORCH_ENV,
        tick: 273,
        oracle_frame: "build/certify/oracle/eclipse-torch-white/frame_7477.png",
        oracle_sha256: "a421278d7d5bcfdb7313d4ea834c96589a4d369b3b82b285779c575149644cee",
        recipe: Some(&TAPE_46),
    },
    Pair {
        name: "eclipse-torch-fast-clear",
        env: ECLIPSE_TORCH_ENV,
        tick: 274,
        oracle_frame: "build/certify/oracle/eclipse-torch-white/frame_7478.png",
        oracle_sha256: "76396a9f9b3c5605aded84d8603f78198227859fa64264e1b158f6ea65fed754",
        recipe: Some(&TAPE_46),
    },
    Pair {
        name: "eclipse-torch-med-last",
        env: ECLIPSE_TORCH_ENV,
        tick: 289,
        oracle_frame: "build/certify/oracle/eclipse-torch-white/frame_7493.png",
        oracle_sha256: "f561270ade3deea34b016152762bfed67d58a47cf9ad8f0a3d786a7e7941c675",
        recipe: Some(&TAPE_46),
    },
    Pair {
        name: "eclipse-torch-med-clear",
        env: ECLIPSE_TORCH_ENV,
        tick: 290,
        oracle_frame: "build/certify/oracle/eclipse-torch-white/frame_7494.png",
        oracle_sha256: "146cf0d7960a8bd15d984180b5f89cffb61ef6b2c94dc0fd963f0b763b31634b",
        recipe: Some(&TAPE_46),
    },
    Pair {
        name: "eclipse-torch-slow-last",
        env: ECLIPSE_TORCH_ENV,
        tick: 305,
        oracle_frame: "build/certify/oracle/eclipse-torch-white/frame_7509.png",
        oracle_sha256: "e19807d21b2e519835487a732ed59e2a1117a68ad9618c87fb13a20279b451d5",
        recipe: Some(&TAPE_46),
    },
    Pair {
        name: "eclipse-torch-all-clear",
        env: ECLIPSE_TORCH_ENV,
        tick: 306,
        oracle_frame: "build/certify/oracle/eclipse-torch-white/frame_7510.png",
        oracle_sha256: "4989ffaaaa074057c9799097df13f1919b0b40991b53252d1447542f11c3e8d4",
        recipe: Some(&TAPE_46),
    },
    Pair {
        name: "preemptive-first",
        env: PREEMPTIVE_ENV,
        tick: 31,
        oracle_frame: "build/certify/oracle/preemptive/frame_24842.png",
        oracle_sha256: "9ff2e6a28c1db6252ed427d092fb34ccc25252f637142f6410d6af2abb68c4ab",
        recipe: Some(&TAPE_07_PREEMPTIVE),
    },
    Pair {
        name: "preemptive-grown",
        env: PREEMPTIVE_ENV,
        tick: 38,
        oracle_frame: "build/certify/oracle/preemptive/frame_24849.png",
        oracle_sha256: "927d56c45a81141f13035a5989e67715e4904d3babe126263436d659de2c16ca",
        recipe: Some(&TAPE_07_PREEMPTIVE),
    },
    Pair {
        name: "preemptive-text",
        env: PREEMPTIVE_ENV,
        tick: 39,
        oracle_frame: "build/certify/oracle/preemptive/frame_24850.png",
        oracle_sha256: "66814df00035fc5969176679b5948d25a5d7fda3268822c08f594a01a57c48bc",
        recipe: Some(&TAPE_07_PREEMPTIVE),
    },
    Pair {
        name: "preemptive-text-last",
        env: PREEMPTIVE_ENV,
        tick: 75,
        oracle_frame: "build/certify/oracle/preemptive/frame_24886.png",
        oracle_sha256: "ce4cc6806cc624604800cf62b498d9e20633aae5b49462b77beacba1683f2926",
        recipe: Some(&TAPE_07_PREEMPTIVE),
    },
    Pair {
        name: "preemptive-close",
        env: PREEMPTIVE_ENV,
        tick: 76,
        oracle_frame: "build/certify/oracle/preemptive/frame_24887.png",
        oracle_sha256: "039cc9b0d05cc0f55bfde5da5e98e0216f2b0997f3414992deb16db1ab30c008",
        recipe: Some(&TAPE_07_PREEMPTIVE),
    },
    Pair {
        name: "preemptive-thin",
        env: PREEMPTIVE_ENV,
        tick: 83,
        oracle_frame: "build/certify/oracle/preemptive/frame_24894.png",
        oracle_sha256: "e5c29d8cf7c0df1c4be9ad4a1a2e7ccd8402ab88fd035d35e10c719bb90ae065",
        recipe: Some(&TAPE_07_PREEMPTIVE),
    },
    Pair {
        name: "preemptive-options-grow",
        env: PREEMPTIVE_ENV,
        tick: 86,
        oracle_frame: "build/certify/oracle/preemptive/frame_24897.png",
        oracle_sha256: "aebd027d26a666dfb791379e326c72213d290ca0e06630385ea1156c9e7a1915",
        recipe: Some(&TAPE_07_PREEMPTIVE),
    },
    Pair {
        name: "preemptive-options",
        env: PREEMPTIVE_ENV,
        tick: 89,
        oracle_frame: "build/certify/oracle/preemptive/frame_24900.png",
        oracle_sha256: "35f64c538781647f4fede4aeb15c23d253e43f4c14ad1173a065a999dd0f6eb5",
        recipe: Some(&TAPE_07_PREEMPTIVE),
    },
];

/// Look up a pair by exact name.
#[must_use]
pub fn find_pair<'a>(pairs: &'a [Pair<'a>], name: &str) -> Option<&'a Pair<'a>> {
    pairs.iter().find(|pair| pair.name == name)
}

/// Select pairs matching `only` in table order, or all pairs when `only` is empty.
///
/// Fails closed if `only` names a pair that does not exist in `pairs`.
pub fn select_pairs<'a>(pairs: &[Pair<'a>], only: &[&str]) -> Result<Vec<Pair<'a>>, String> {
    validate_pairs(pairs)?;
    if only.is_empty() {
        return Ok(pairs.to_vec());
    }
    let known: BTreeSet<&str> = pairs.iter().map(|pair| pair.name).collect();
    for &name in only {
        if !known.contains(name) {
            return Err(format!("unknown certification pair {name:?}"));
        }
    }
    let wanted: BTreeSet<&str> = only.iter().copied().collect();
    Ok(pairs
        .iter()
        .copied()
        .filter(|pair| wanted.contains(pair.name))
        .collect())
}

/// Format one `--list` summary line for a pair.
pub fn list_line(pair: &Pair<'_>) -> Result<String, String> {
    let env = pair.env_map()?;
    let env_entries = env
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(format!(
        "{}: tick {} vs {} {{{env_entries}}}",
        pair.name, pair.tick, pair.oracle_frame
    ))
}
