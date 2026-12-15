//! Reusable battle presentation state and its last observed sample. Only
//! observing a new loop iteration can advance a body. An upload or a
//! comparison can read the same frame any number of times.

use std::collections::BTreeMap;

use psiv_core::battle::{FighterId, Side};
use psiv_data::{CommandUiArt, DamageDigitArt, DialogueSet, PackOverlay};
use psiv_runtime::{
    AttackView, BattleFrame, BattleIdentity, BattleLoadView, BattleStart, BattleView, SessionStamp,
};

use super::art::{BattleArt, Pictures as Source};
use super::attack::{self, Attack, AttackSheets};
use super::enemy::EnemyBody;
use super::loading::{Loading, Plane};
use super::party::PartyPlane;
use super::setup::BattleSetup;
use super::window_lines::WindowLines;
use super::{BattleChrome, CommandTiles, DrawList, Pictures};
use crate::surface::{Sheet, Surface};

/// Changes to one slot, including what happens when Fusion or a form
/// change reloads it. A missing status leaves the current body in place.
struct EnemyCue<'a> {
    pub replacement: Option<(u16, u8)>,
    pub visible: Option<bool>,
    pub attack: Option<&'a AttackView>,
}

#[must_use]
fn enemy_cue(view: &BattleView, fighter: FighterId, current: u16) -> EnemyCue<'_> {
    let status = view.enemies.iter().find(|e| e.fighter == fighter.get());
    EnemyCue {
        replacement: status
            .filter(|e| e.enemy_id != current)
            .and_then(|e| Some((e.enemy_id, e.position?))),
        visible: status.map(|e| e.visible),
        attack: view.attacks.iter().find(|a| a.event.actor == fighter),
    }
}

struct Enemy {
    fighter: FighterId,
    id: u16,
    at: [i32; 2],
    visible: bool,
    body: EnemyBody,
    sheets: Option<AttackSheets<Sheet>>,
    attack: Option<AttackView>,
}

impl Enemy {
    fn new(
        art: &BattleArt,
        assets: &impl Source,
        fighter: FighterId,
        id: u16,
        position: u8,
        phase: usize,
    ) -> Result<Self, String> {
        let (at, body) = art.placed_enemy(assets, id, position, phase)?;
        Ok(Self {
            fighter,
            id,
            at,
            visible: true,
            body,
            sheets: match art.enemy_attack(assets, id, position) {
                Ok(sheets) => sheets,
                Err(error) => {
                    assets.invalid_art(error)?;
                    None
                }
            },
            attack: None,
        })
    }

    fn sample(&self) -> Option<Attack<'_, Sheet>> {
        attack::sample(self.attack.as_ref()?, self.sheets.as_ref())
    }

    fn paint_attack(&self, out: &mut Surface, high: bool) -> Result<(), String> {
        if let Some(Attack::Sheet { pictures, position }) = self.sample() {
            let sheet = if high { &pictures.high } else { &pictures.low };
            let at = [
                self.at[0]
                    .checked_add(position[0])
                    .ok_or("attack x overflow")?,
                self.at[1]
                    .checked_add(position[1])
                    .ok_or("attack y overflow")?,
            ];
            out.sprite(sheet, at, false, None);
        }
        Ok(())
    }
}

/// The parts of a battle that change with the formation or an observed frame.
struct BattleCanvas {
    background: Option<Sheet>,
    party: PartyPlane,
    enemies: Vec<Enemy>,
    anchors: BTreeMap<u8, u8>,
    windows: Option<DrawList>,
}

/// Monotonic identity for a sessionless static battle fixture
/// (`PSIV_DEBUG_BATTLE=0x88`) bound to an [`ObservedSnapshot`](crate::presenter).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StaticFixtureIdentity {
    pub(crate) id: u64,
    pub(crate) ticks: u64,
}

/// How the active encounter's setup and lifecycle are bound to a live
/// [`psiv_runtime::Session`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EncounterBinding {
    /// Ordinary runtime battle or entry load whose map, vehicle and background
    /// must match `session.runtime()`.
    Runtime,
    /// Live session-backed battle fixture (`PSIV_DEBUG_BATTLE_WINDOW`,
    /// `PSIV_DEBUG_BATTLE=0x89`) with an explicit fixture `map_id` and
    /// `background` override scoped to one battle `sequence`.
    SessionFixture {
        sequence: u32,
        map_id: u16,
        background: Option<u8>,
    },
    /// Sessionless static battle fixture (`PSIV_DEBUG_BATTLE=0x88`) advanced
    /// only through [`Stage::advance_fixture`].
    StaticFixture(StaticFixtureIdentity),
}

struct Encounter {
    canvas: BattleCanvas,
    map_id: u16,
    background: Option<u8>,
    vehicle_index: Option<u16>,
    /// Active entry-sweep state before the first battle view takes over.
    load: Option<(Loading, BattleLoadView)>,
    /// Last accepted battle view; cleared before observing a new frame so a
    /// rejected frame cannot leave a previous view or picture active.
    view: Option<BattleView>,
    /// Defeat ended the battle while the game-over fade owns the session; keep
    /// the last accepted view drawable until title restore or reset.
    holding_game_over: bool,
    /// Last continuously observed live [`psiv_runtime::Session`] battle
    /// identity accepted for this encounter.
    battle_identity: Option<BattleIdentity>,
    /// Battle counters and seeds can repeat across independent sessions.
    /// A session-bound stage never becomes a static fixture on abort.
    owner: Option<SessionStamp>,
    /// Setup and observation binding for this encounter.
    binding: EncounterBinding,
}

/// Reusable owned battle presenter at 320 by 224, shared by the engine-free
/// comparisons and the Godot shell. Pack art, on-foot and mounted window
/// palettes, and command tiles are prepared once and reused across encounters.
/// The field and the shell's display effects keep separate lifetimes.
#[derive(Default)]
pub struct Stage {
    art: Option<BattleArt>,
    chrome: Option<BattleChrome>,
    /// A mounted battle's windows, by `Vehicle_Index`: the vehicle frame and
    /// cursor tiles in the vehicle's CRAM lines. Built with the on-foot one.
    mounted_chromes: BTreeMap<u16, BattleChrome>,
    commands: Option<CommandTiles>,
    encounter: Option<Encounter>,
    next_fixture_id: u64,
    draw_revision: u64,
}

fn load_pictures(
    overlay: &PackOverlay,
    assets: &impl Source,
    dialogue: &DialogueSet,
) -> Result<Pictures, String> {
    let damage = DamageDigitArt::load_overlay(overlay)
        .map_err(|error| format!("damage-number art failed to load: {error}"))?;
    Ok(Pictures {
        strip: assets.sheet(&dialogue.window.png)?,
        font: assets.sheet("dialogue/menu_font.png")?,
        damage,
    })
}

fn chrome_for<'a>(
    on_foot: Option<&'a BattleChrome>,
    mounted: &'a BTreeMap<u16, BattleChrome>,
    vehicle_index: Option<u16>,
) -> Result<&'a BattleChrome, String> {
    match vehicle_index {
        Some(vehicle) => mounted.get(&vehicle),
        None => on_foot,
    }
    .ok_or_else(|| format!("no battle window art for {vehicle_index:?}"))
}

impl Stage {
    /// Prepare reusable battle art, window palettes (on-foot and every
    /// vehicle) and command tiles from a pack overlay using indexed images.
    pub fn load(overlay: &PackOverlay, dialogue: &DialogueSet) -> Result<Self, String> {
        let command_art = CommandUiArt::load_overlay(overlay).map_err(|e| e.to_string())?;
        Self::load_with(overlay, overlay, dialogue, &command_art)
    }

    /// Prepare reusable battle resources using a caller-supplied image
    /// decoder and pre-validated command art. Strict sources fail on any
    /// missing or malformed asset; lenient sources report diagnostics through
    /// [`Source::invalid_art`] and retain what loaded.
    pub fn load_with(
        overlay: &PackOverlay,
        assets: &impl Source,
        dialogue: &DialogueSet,
        command_art: &CommandUiArt,
    ) -> Result<Self, String> {
        let art = match BattleArt::load(overlay) {
            Ok(art) => Some(art),
            Err(error) => {
                assets.invalid_art(format!("battle art failed to load: {error}"))?;
                None
            }
        };
        // Without the art tables the inks are unknown: lines 0-2 draw black.
        let lines = art.as_ref().map_or_else(
            || WindowLines::on_foot(0x0600, [0; 3]),
            BattleArt::window_lines,
        );
        let commands = match CommandTiles::new(command_art) {
            Some(commands) => Some(commands),
            None => {
                assets.invalid_art("invalid command art".into())?;
                None
            }
        };
        let pictures = match load_pictures(overlay, assets, dialogue) {
            Ok(pictures) => pictures,
            Err(error) => {
                assets.invalid_art(error)?;
                return Ok(Self {
                    art,
                    chrome: None,
                    mounted_chromes: BTreeMap::new(),
                    commands,
                    encounter: None,
                    next_fixture_id: 0,
                    draw_revision: 0,
                });
            }
        };
        let chrome = match BattleChrome::on_foot(&pictures, dialogue, &lines) {
            Some(chrome) => Some(chrome),
            None => {
                assets.invalid_art("invalid battle window art".into())?;
                None
            }
        };
        let mut mounted_chromes = BTreeMap::new();
        if let Some(art) = &art {
            for id in art.vehicle_indices() {
                let mounted = art.vehicle_line_3(id).and_then(|line| {
                    BattleChrome::mounted(&pictures, dialogue, &lines, command_art, id, line)
                });
                match mounted {
                    Some(chrome) => {
                        mounted_chromes.insert(id, chrome);
                    }
                    None => {
                        assets.invalid_art(format!(
                            "window or panel art for Vehicle_Index {id} failed to build"
                        ))?;
                    }
                }
            }
        }
        Ok(Self {
            art,
            chrome,
            mounted_chromes,
            commands,
            encounter: None,
            next_fixture_id: 0,
            draw_revision: 0,
        })
    }

    /// Resolve a fresh encounter from `setup`, dropping any prior encounter.
    pub fn begin(&mut self, assets: &impl Source, setup: &BattleSetup) -> Result<(), String> {
        self.reset();
        let art = self.art.as_ref().ok_or("no battle art")?;
        let canvas = BattleCanvas::prepare(assets, art, setup)?;
        self.encounter = Some(Encounter {
            canvas,
            map_id: setup.map_id,
            background: setup.background,
            vehicle_index: setup.vehicle_index,
            load: None,
            view: None,
            holding_game_over: false,
            battle_identity: None,
            owner: None,
            binding: EncounterBinding::Runtime,
        });
        self.draw_revision = self.draw_revision.wrapping_add(1);
        Ok(())
    }

    /// The first frame snapshots the formation. Further frames of the same
    /// entry update only its scroll, visibility and palette state. A different
    /// formation, boss or restarted sweep cancels an unfinished entry.
    pub fn enter_load(
        &mut self,
        assets: &impl Source,
        view: BattleLoadView,
        setup: impl FnOnce() -> Result<BattleSetup, String>,
    ) -> Result<bool, String> {
        let started = self.loading_view().is_none_or(|prev| {
            prev.start != view.start || view.foreground_rows < prev.foreground_rows
        });
        if started {
            self.reset();
            self.begin(assets, &setup()?)?;
        }
        let encounter = self.encounter.as_mut().ok_or("no prepared battle")?;
        let (_, current) = encounter
            .load
            .get_or_insert_with(|| (encounter.canvas.loading(), view));
        *current = view;
        self.draw_revision = self.draw_revision.wrapping_add(1);
        Ok(started)
    }

    /// Keep a matching entry's prepared formation and overlay clocks. Return
    /// true when a direct start or interrupted entry required fresh setup.
    pub fn start_or_handoff(
        &mut self,
        assets: &impl Source,
        start: BattleStart,
        setup: impl FnOnce() -> Result<BattleSetup, String>,
    ) -> Result<bool, String> {
        if let Some(encounter) = self.encounter.as_mut()
            && let Some((_, view)) = encounter.load.take()
            && view.start == start
        {
            encounter.holding_game_over = false;
            encounter.battle_identity = None;
            return Ok(false);
        }
        self.reset();
        self.begin(assets, &setup()?)?;
        Ok(true)
    }

    /// Consume one runtime frame. The returned view can still supply
    /// diagnostics without allowing another update for the same loop. Clears
    /// any loading state and previous accepted view first so a rejected frame
    /// cannot leave an earlier picture drawable.
    pub fn observe(
        &mut self,
        assets: &impl Source,
        frame: BattleFrame,
    ) -> Result<BattleView, String> {
        let encounter = self.encounter.as_mut().ok_or("no prepared battle")?;
        encounter.load = None;
        encounter.view = None;
        encounter.holding_game_over = false;
        encounter.battle_identity = None;
        encounter.canvas.invalidate();
        let chrome = chrome_for(
            self.chrome.as_ref(),
            &self.mounted_chromes,
            encounter.vehicle_index,
        )?;
        let art = self.art.as_ref().ok_or("no battle art")?;
        if self.commands.is_none() {
            return Err("no command sheet".into());
        }
        let view = encounter.canvas.observe(assets, art, chrome, frame)?;
        encounter.view = Some(view.clone());
        self.draw_revision = self.draw_revision.wrapping_add(1);
        Ok(view)
    }

    /// Repaint the last observed loading or battle frame without advancing
    /// any clock. A missing or rejected frame clears `out`.
    pub fn draw(&self, out: &mut Surface) -> Result<(), String> {
        if let Err(error) = self.paint(out) {
            out.clear();
            return Err(error);
        }
        Ok(())
    }

    fn paint(&self, out: &mut Surface) -> Result<(), String> {
        let encounter = self.encounter.as_ref().ok_or("no prepared battle")?;
        if let Some((loader, view)) = &encounter.load {
            loader.draw(*view, out);
            return Ok(());
        }
        if encounter.view.is_none() {
            return Err("no accepted battle view".into());
        }
        let chrome = chrome_for(
            self.chrome.as_ref(),
            &self.mounted_chromes,
            encounter.vehicle_index,
        )?;
        let commands = self.commands.as_ref().ok_or("no command sheet")?;
        encounter.canvas.draw(out, chrome, commands)
    }

    /// Observe one runtime frame and draw it into `out`. If either step
    /// fails, `out` is cleared and no accepted view remains exposed.
    pub fn present(
        &mut self,
        assets: &impl Source,
        frame: BattleFrame,
        out: &mut Surface,
    ) -> Result<(), String> {
        if let Err(error) = self.observe(assets, frame) {
            out.clear();
            return Err(error);
        }
        if let Err(error) = self.draw(out) {
            if let Some(encounter) = self.encounter.as_mut() {
                encounter.view = None;
                encounter.canvas.invalidate();
                self.draw_revision = self.draw_revision.wrapping_add(1);
            }
            return Err(error);
        }
        Ok(())
    }

    /// Drop the active encounter's poses, attack sheets, overlay clocks,
    /// loader snapshot and view while retaining the reusable pack resources.
    pub fn reset(&mut self) {
        if self.encounter.is_some() {
            self.encounter = None;
            self.draw_revision = self.draw_revision.wrapping_add(1);
        }
    }

    /// Monotonic counter incremented whenever this stage's drawable loading or
    /// battle snapshot changes. Stationary frames and defeat-hold ticks keep
    /// the same revision so compositors can reuse their last surface.
    #[must_use]
    pub fn draw_revision(&self) -> u64 {
        self.draw_revision
    }

    #[must_use]
    pub fn active(&self) -> bool {
        self.encounter.is_some()
    }

    #[must_use]
    pub fn loading(&self) -> bool {
        self.loading_view().is_some()
    }

    /// The last observed entry-sweep snapshot while loading owns the stage.
    #[must_use]
    pub fn loading_view(&self) -> Option<BattleLoadView> {
        let (_, view) = self.encounter.as_ref()?.load.as_ref()?;
        Some(*view)
    }

    /// The mounted vehicle selector prepared for the active encounter, if any.
    #[must_use]
    pub fn vehicle_index(&self) -> Option<u16> {
        self.encounter.as_ref()?.vehicle_index
    }

    #[must_use]
    pub(crate) fn map_id(&self) -> Option<u16> {
        Some(self.encounter.as_ref()?.map_id)
    }

    #[must_use]
    pub(crate) fn background(&self) -> Option<Option<u8>> {
        Some(self.encounter.as_ref()?.background)
    }

    #[must_use]
    pub(crate) fn battle_identity(&self) -> Option<BattleIdentity> {
        self.encounter.as_ref()?.battle_identity
    }

    #[must_use]
    pub(crate) fn static_fixture_identity(&self) -> Option<StaticFixtureIdentity> {
        match self.encounter.as_ref()?.binding {
            EncounterBinding::StaticFixture(identity) => Some(identity),
            EncounterBinding::Runtime | EncounterBinding::SessionFixture { .. } => None,
        }
    }

    #[must_use]
    pub(crate) fn owner(&self) -> Option<SessionStamp> {
        self.encounter.as_ref()?.owner
    }

    /// Whether [`Self::draw`] currently has a valid loading snapshot or
    /// accepted battle view to paint.
    #[must_use]
    pub fn drawable(&self) -> bool {
        let Some(encounter) = self.encounter.as_ref() else {
            return false;
        };
        if encounter.load.is_some() {
            return true;
        }
        encounter.view.is_some()
            && encounter.canvas.has_windows()
            && chrome_for(
                self.chrome.as_ref(),
                &self.mounted_chromes,
                encounter.vehicle_index,
            )
            .is_ok()
            && self.commands.is_some()
    }

    /// Whether defeat ended the battle and the stage is holding its final view
    /// beneath the game-over fade until the title returns or [`Self::reset`]
    /// clears it.
    #[must_use]
    pub fn holding_game_over(&self) -> bool {
        self.encounter
            .as_ref()
            .is_some_and(|encounter| encounter.holding_game_over)
    }

    /// The last accepted battle view, once the runtime has produced one.
    #[must_use]
    pub fn view(&self) -> Option<&BattleView> {
        self.encounter
            .as_ref()
            .and_then(|encounter| encounter.view.as_ref())
    }

    /// Piece clocks on the first enemy, in cartridge order.
    #[must_use]
    pub fn overlay_clocks(&self) -> Vec<(usize, u8)> {
        self.encounter
            .as_ref()
            .map_or_else(Vec::new, |encounter| encounter.canvas.overlay_clocks())
    }

    pub fn enemies(&self) -> impl Iterator<Item = EnemyDraw> + '_ {
        self.encounter
            .iter()
            .flat_map(|encounter| encounter.canvas.enemies())
    }

    /// Count of enabled enemy bodies, or `None` when no encounter is active.
    /// During loading, enabled bodies can still be masked by a loader row.
    #[must_use]
    pub fn enabled_bodies(&self) -> Option<usize> {
        let encounter = self.encounter.as_ref()?;
        if let Some((loader, view)) = &encounter.load {
            return Some(loader.visible(*view).count());
        }
        Some(encounter.canvas.enemies().filter(|e| e.visible).count())
    }
}

/// One enemy's live paint parameters for native diagnostics. A sheet has
/// separate high and low priorities. A flash only tints the body.
pub struct EnemyDraw {
    pub fighter: FighterId,
    pub enemy_id: u16,
    pub visible: bool,
    pub effect: Option<Effect>,
    pub elapsed: Option<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Sheet,
    Flash([u8; 4]),
}

impl Enemy {
    fn draw_state(&self) -> EnemyDraw {
        let effect = self.sample().map(|sample| match sample {
            Attack::Sheet { .. } => Effect::Sheet,
            Attack::Flash(tint) => Effect::Flash(tint),
        });
        EnemyDraw {
            fighter: self.fighter,
            enemy_id: self.id,
            visible: self.visible,
            effect,
            elapsed: self
                .attack
                .as_ref()
                .filter(|_| effect.is_some())
                .map(|a| a.elapsed),
        }
    }
}

impl BattleCanvas {
    /// Resolve the formation once, before the loader or the first direct view.
    fn prepare(assets: &impl Source, art: &BattleArt, setup: &BattleSetup) -> Result<Self, String> {
        let background_id = if setup
            .background
            .and_then(|id| art.background_path_by_index(id))
            .is_some()
        {
            setup.background
        } else {
            assets.invalid_art(format!(
                "battle background selection has no asset for map {:#05x}; using background 0 provisionally",
                setup.map_id
            ))?;
            Some(0)
        };
        let mut anchors = BTreeMap::new();
        let mut enemies = Vec::with_capacity(setup.enemies.len());
        for actor in &setup.enemies {
            let id = actor.fighter_id;
            let fighter = FighterId::new(id)
                .filter(|f| f.side() == Side::Enemy)
                .ok_or_else(|| format!("invalid enemy fighter {id}"))?;
            if anchors.insert(id, actor.position).is_some() {
                return Err(format!("duplicate enemy fighter {id}"));
            }
            match Enemy::new(
                art,
                assets,
                fighter,
                actor.enemy_id,
                actor.position,
                setup.enemy_animation_phase_ticks,
            ) {
                Ok(enemy) => enemies.push(enemy),
                Err(error) => assets.invalid_art(error)?,
            }
        }
        Ok(Self {
            background: match art.background(assets, background_id) {
                Ok(picture) => Some(picture),
                Err(error) => {
                    assets.invalid_art(error)?;
                    None
                }
            },
            party: PartyPlane::load(art, assets, setup)?,
            enemies,
            anchors,
            windows: None,
        })
    }

    fn invalidate(&mut self) {
        self.windows = None;
    }

    fn has_windows(&self) -> bool {
        self.windows.is_some()
    }

    /// Freeze the exact pose about to roll onto the field. No GPU readback
    /// or second decode is needed to choose the first animation frame.
    fn loading(&self) -> Loading {
        Loading {
            background: self
                .background
                .as_ref()
                .map(|sheet| Plane::from_sheet(sheet, [0, 0])),
            enemies: self
                .enemies
                .iter()
                .map(|e| (e.fighter, Plane::from_sheet(e.body.picture(), e.at)))
                .collect(),
        }
    }

    fn enemies(&self) -> impl Iterator<Item = EnemyDraw> + '_ {
        self.enemies.iter().map(Enemy::draw_state)
    }

    /// Piece clocks on the first enemy, in cartridge order.
    fn overlay_clocks(&self) -> Vec<(usize, u8)> {
        self.enemies
            .first()
            .map_or_else(Vec::new, |e| e.body.clocks())
    }

    /// Advance old pieces before applying the view. A replacement starts
    /// with fresh timers and a new freeze takes effect afterwards.
    fn observe(
        &mut self,
        assets: &impl Source,
        art: &BattleArt,
        chrome: &BattleChrome,
        frame: BattleFrame,
    ) -> Result<BattleView, String> {
        self.windows = None;
        let view = super::enemy::observe_loop(frame, self.enemies.iter_mut().map(|e| &mut e.body))?;
        for enemy in &mut self.enemies {
            let fighter = enemy.fighter;
            let cue = enemy_cue(&view, fighter, enemy.id);
            if let Some((id, position)) = cue.replacement {
                match Enemy::new(art, assets, fighter, id, position, 0) {
                    Ok(next) => {
                        *enemy = next;
                        self.anchors.insert(fighter.get(), position);
                    }
                    Err(error) => assets.invalid_art(error)?,
                }
            }
            if let Some(visible) = cue.visible {
                enemy.visible = visible;
            }
            enemy
                .body
                .set_frozen_piece(cue.attack.and_then(|a| a.frozen_overlay));
            enemy.attack = cue.attack.cloned();
        }
        self.party.observe(&view, art, assets)?;
        let windows = chrome.draw_list(&view, &self.anchors);
        if !windows.unknown_skills.is_empty() {
            assets.invalid_art(format!(
                "unknown vehicle skills {:?}",
                windows.unknown_skills
            ))?;
        }
        self.windows = Some(windows);
        Ok(view)
    }

    /// Produce the last observed frame without touching any clock. A
    /// rejected view or invalid blit cannot leave a previous result visible.
    fn draw(
        &self,
        out: &mut Surface,
        chrome: &BattleChrome,
        commands: &CommandTiles,
    ) -> Result<(), String> {
        if let Err(error) = self.paint(out, chrome, commands) {
            out.clear();
            return Err(error);
        }
        Ok(())
    }

    fn paint(
        &self,
        out: &mut Surface,
        chrome: &BattleChrome,
        commands: &CommandTiles,
    ) -> Result<(), String> {
        let windows = self.windows.as_ref().ok_or("no accepted battle view")?;
        out.pixels_mut().fill([0, 0, 0, 255]);
        if let Some(background) = &self.background {
            out.sprite(background, [0, 0], false, None);
        }
        paint_sprites(out, &self.enemies, &self.party)?;
        chrome
            .paint(windows, commands, out)
            .map_err(|bad| format!("cannot draw battle window {bad:?}"))
    }
}

fn paint_sprites(out: &mut Surface, enemies: &[Enemy], party: &PartyPlane) -> Result<(), String> {
    let visible = || enemies.iter().filter(|e| e.visible);
    for enemy in visible() {
        let tint = match enemy.draw_state().effect {
            Some(Effect::Flash(tint)) => Some(tint),
            _ => None,
        };
        out.sprite(enemy.body.picture(), enemy.at, false, tint);
    }
    // All bodies come before any attack objects. A hidden body
    // hides its attack children too. See layout::attack_layer_offset.
    for enemy in visible() {
        enemy.paint_attack(out, false)?;
    }
    party.paint(out);
    for enemy in visible() {
        enemy.paint_attack(out, true)?;
    }
    Ok(())
}

mod session;
pub(crate) use session::ObservedPhase;
pub use session::{BattleDriver, BattleEntered, BattleStep, ObservedBattle};

#[cfg(test)]
mod tests;
