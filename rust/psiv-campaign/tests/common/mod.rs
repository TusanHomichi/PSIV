//! Shared test inputs: the local runtime pack, skipped with a clear message
//! when it is absent (it is a git-ignored local asset).

#![expect(
    dead_code,
    reason = "each integration test binary uses a subset of this helper module"
)]

use std::sync::OnceLock;

use psiv_core::{CharId, Flag, GameState, PARTY_SLOTS, RetailLocation, RetailSave};
use psiv_data::{BattleFiles, GameData};
use psiv_runtime::Session;

/// The real route this crate ships.
pub const MAIN_ROUTE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/routes/main.json");

/// The real route's text.
pub fn main_text() -> String {
    std::fs::read_to_string(MAIN_ROUTE).expect("routes/main.json is committed")
}

/// The `psiv-campaign` binary this crate builds.
pub fn bin() -> std::process::Command {
    std::process::Command::new(env!("CARGO_BIN_EXE_psiv-campaign"))
}

pub fn event_flag(driver: &psiv_campaign::driver::Driver, id: u16) -> bool {
    driver.runtime().game().is_set(Flag::event(id))
}

pub struct Pack {
    pub data: GameData,
    pub battle: BattleFiles,
}

/// The pack `pack()` reads: `PSIV_RUNTIME_PACK` when set (a scratch pack built
/// from a revision's own extractors), else the repository's `runtime-pack`.
pub fn pack_dir() -> std::path::PathBuf {
    std::env::var_os("PSIV_RUNTIME_PACK")
        .map_or_else(psiv_testkit::runtime_pack_dir, std::path::PathBuf::from)
}

/// The loaded pack, or `None` (after saying so) when it is absent.
pub fn pack() -> Option<&'static Pack> {
    static PACK_CELL: OnceLock<Option<Pack>> = OnceLock::new();
    PACK_CELL
        .get_or_init(|| {
            let dir = pack_dir();
            if !dir.join("manifest.json").is_file() {
                eprintln!("runtime pack not present at {}; skipping", dir.display());
                return None;
            }
            Some(Pack {
                data: GameData::load(&dir).expect("pack loads"),
                battle: BattleFiles::load(&dir).expect("battle files load"),
            })
        })
        .as_ref()
}

/// Builder for hand-placed `Session::from_save` integration test fixtures.
pub struct Scenario {
    map: u16,
    x: u16,
    y: u16,
    world_index: u16,
    map_index_2: u16,
    party: [Option<CharId>; PARTY_SLOTS],
    flags: Vec<u16>,
    items: Vec<u8>,
    money: Option<u32>,
}

impl Scenario {
    pub fn new(map: u16, x: u16, y: u16) -> Self {
        Self {
            map,
            x,
            y,
            world_index: 0,
            map_index_2: 0,
            party: [None; PARTY_SLOTS],
            flags: Vec::new(),
            items: Vec::new(),
            money: None,
        }
    }

    pub fn world(mut self, world_index: u16) -> Self {
        self.world_index = world_index;
        self
    }

    pub fn party(mut self, chars: &[u8]) -> Self {
        assert!(
            chars.len() <= PARTY_SLOTS,
            "party exceeds {PARTY_SLOTS} slots"
        );
        self.party = [None; PARTY_SLOTS];
        for (slot, &who) in chars.iter().enumerate() {
            self.party[slot] = Some(CharId(who));
        }
        self
    }

    pub fn party_slots(mut self, party: [Option<CharId>; PARTY_SLOTS]) -> Self {
        self.party = party;
        self
    }

    pub fn flags(mut self, flags: &[u16]) -> Self {
        self.flags.extend_from_slice(flags);
        self
    }

    pub fn items(mut self, items: &[u8]) -> Self {
        self.items.extend_from_slice(items);
        self
    }

    pub fn money(mut self, money: u32) -> Self {
        self.money = Some(money);
        self
    }

    pub fn build(self) -> Option<Session> {
        self.build_with(|_| {})
    }

    pub fn build_with(self, edit: impl FnOnce(&mut GameState)) -> Option<Session> {
        self.build_with_state(edit).map(|(session, _)| session)
    }

    pub fn build_with_state(
        self,
        edit: impl FnOnce(&mut GameState),
    ) -> Option<(Session, GameState)> {
        let set = pack()?;
        let initial = Session::start(set.data.clone())
            .with_battles(set.battle.clone())
            .field()
            .expect("the pack boots");
        let mut game = GameState::from_snapshot(&initial.runtime().game().snapshot());
        game.set_party(self.party);
        for flag in self.flags {
            game.set(Flag::event(flag)).expect("flag in range");
        }
        for item in self.items {
            game.inventory_mut().add(item).expect("room in the bag");
        }
        if let Some(money) = self.money {
            game.set_money(money);
        }
        edit(&mut game);
        let session = Session::start(set.data.clone())
            .with_battles(set.battle.clone())
            .from_save(RetailSave {
                snapshot: game.snapshot(),
                location: RetailLocation {
                    world_index: self.world_index,
                    map_index_2: self.map_index_2,
                    map_index: self.map,
                    char_x: self.x * 16,
                    char_y: self.y * 16,
                },
            })
            .expect("the map loads");
        Some((session, game))
    }
}

/// A command window for fighter `actor` on the actions page, with nothing
/// listed: tests fill in what the case needs.
pub fn menu_window(actor: u8) -> psiv_runtime::CommandMenuView {
    psiv_runtime::CommandMenuView {
        growing: None,
        settling: false,
        strip: None,
        list: None,
        title: String::new(),
        page: psiv_runtime::MenuPage::Actions,
        rows: Vec::new(),
        cursor: 0,
        actor: Some(actor),
        character: Some(actor - 1),
        party: Vec::new(),
        enemies: vec![6],
        techniques: Vec::new(),
        skills: Vec::new(),
        targets: Vec::new(),
    }
}
