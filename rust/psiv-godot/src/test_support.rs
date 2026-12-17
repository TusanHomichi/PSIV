//! Shared unit-test fixtures for `psiv-godot`.

use std::sync::OnceLock;

use psiv_data::GameData;

/// Process-cached [`GameData`] load for read-only retail pack unit tests.
pub(crate) fn retail_game_data() -> Option<&'static GameData> {
    static DATA: OnceLock<Option<GameData>> = OnceLock::new();
    if let Some(cached) = DATA.get() {
        if cached.is_none() {
            eprintln!("runtime pack not present (manifest.json); skipping");
        }
        return cached.as_ref();
    }
    let pack = psiv_shell::test_support::runtime_pack();
    DATA.get_or_init(|| pack.map(|dir| GameData::load(&dir).expect("retail pack loads")))
        .as_ref()
}
