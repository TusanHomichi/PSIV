use std::path::PathBuf;
use std::sync::OnceLock;

use psiv_data::{BattleFiles, GameData};

static GAME_DATA: OnceLock<GameData> = OnceLock::new();
static BATTLE_FILES: OnceLock<BattleFiles> = OnceLock::new();

pub fn pack_path(marker: &str) -> Option<PathBuf> {
    psiv_testkit::runtime_pack(marker)
}

pub fn game_data() -> GameData {
    GAME_DATA
        .get_or_init(|| GameData::load(&psiv_testkit::runtime_pack_dir()).expect("pack loads"))
        .clone()
}

pub fn battle_files() -> BattleFiles {
    BATTLE_FILES
        .get_or_init(|| {
            BattleFiles::load(&psiv_testkit::runtime_pack_dir()).expect("battle files load")
        })
        .clone()
}

pub fn try_both(marker: &str) -> Option<(GameData, BattleFiles)> {
    pack_path(marker)?;
    Some((game_data(), battle_files()))
}
