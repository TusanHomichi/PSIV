//! Observe an escape from the Tonoe basement and travel to MILE. TECH
//! and ITEM use the same destinations and the same two acknowledgements.

#[cfg(test)]
mod tests;

use super::{Action, choose};
use psiv_core::{Cell, MapId};
use psiv_runtime::{
    Button, CampCharacter, CampPage, CampView, ESCAPIPE, HINAS, RYUKA, Runtime, TELEPIPE,
    TOWN_PAGE_ROWS,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Way {
    Techniques,
    Pipes,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Open,
    Blocked,
    Close,
    Escape,
    LeaveBasement,
    Browse,
    Cancel,
    Select,
    Arrive,
    Save,
}

pub(super) struct Journey {
    way: Way,
    step: Step,
    party: Vec<CampCharacter>,
}

const FULL_BAG: &[u8] = &[125, TELEPIPE, ESCAPIPE, TELEPIPE, 126];
const AFTER_ESCAPE: &[u8] = &[125, TELEPIPE, TELEPIPE, 126];
const AFTER_CONFIRM: &[u8] = &[125, TELEPIPE, 126];

impl Journey {
    pub(super) fn new(way: Way) -> Self {
        Self {
            way,
            step: Step::Open,
            party: Vec::new(),
        }
    }

    fn location(rt: &Runtime, map: u16, previous: u16, cell: Cell) -> Result<(), String> {
        if (rt.map_id(), rt.previous_map_id(), rt.state().cell()) != (MapId(map), previous, cell) {
            return Err(format!(
                "expected travel location {map:02x} from {previous:02x} at {cell:?}"
            ));
        }
        Ok(())
    }

    fn resources(
        &self,
        rt: &Runtime,
        camp: &CampView,
        tp: u16,
        items: &[u8],
    ) -> Result<(), String> {
        match self.way {
            Way::Pipes => {
                let slots = rt.game().inventory().slots();
                if slots.get(..items.len()) != Some(items)
                    || slots[items.len()..].iter().any(|id| *id != 0)
                {
                    return Err("wrong pipe removed or inventory changed out of turn".into());
                }
            }
            Way::Techniques => {
                if !camp
                    .snapshot
                    .party
                    .get(1)
                    .is_some_and(|caster| caster.id == 0 && caster.current_tp == tp)
                {
                    return Err(format!("expected Chaz in slot two with {tp} TP"));
                }
            }
        }
        Ok(())
    }

    fn select(&self, camp: &CampView, escape: bool) -> Result<Action, String> {
        Ok(match (self.way, camp.page) {
            (Way::Pipes, CampPage::Root) => choose(camp.root_selection, 0),
            (Way::Pipes, CampPage::ItemList) => choose(
                camp.item_selection,
                if self.step == Step::Blocked { 3 } else { 2 },
            ),
            (Way::Techniques, CampPage::Root) => choose(camp.root_selection, 1),
            (Way::Techniques, CampPage::AbilityCharacters) => {
                choose(camp.ability_character_selection, 1)
            }
            (Way::Techniques, CampPage::AbilityList) => {
                let id = if escape { HINAS } else { RYUKA };
                let row = camp
                    .ability_options
                    .iter()
                    .position(|a| a.id == id)
                    .ok_or_else(|| format!("missing travel technique {id}"))?;
                choose(camp.ability_selection, row)
            }
            _ => Action::Wait,
        })
    }

    fn label(&self, spell: &str, pipe: &str) -> String {
        match self.way {
            Way::Techniques => spell,
            Way::Pipes => pipe,
        }
        .into()
    }

    // Both arrival photographs include the very next input to reopen Camp.
    fn field(&mut self, rt: &Runtime) -> Result<Action, String> {
        let label = match self.step {
            Step::LeaveBasement => {
                Self::location(rt, 0x42, 0x47, Cell::new(31, 28))?;
                self.step = Step::Browse;
                self.label("hinas-arrived", "escapipe-arrived")
            }
            Step::Arrive => {
                Self::location(rt, 0, 0x1d, Cell::new(61, 102))?;
                self.step = Step::Save;
                self.label("ryuka-arrived", "telepipe-arrived")
            }
            Step::Open => {
                Self::location(rt, 0x47, 0x42, Cell::new(30, 45))?;
                return Ok(Action::Press(Button::Camp));
            }
            _ => return Err("travel closed Camp before acknowledgement".into()),
        };
        Ok(Action::RecordAndPress(label, Button::Camp))
    }

    /// Hand off to the common SAVE sequence after the second arrival.
    pub(super) fn next(
        &mut self,
        rt: &Runtime,
        view: Option<&CampView>,
    ) -> Result<Option<Action>, String> {
        let Some(camp) = view else {
            return self.field(rt).map(Some);
        };
        if self.step != Step::Open && self.way == Way::Pipes && self.party != camp.snapshot.party {
            return Err("using pipes changed the party".into());
        }
        let page = camp.page;
        let action = match self.step {
            Step::Open => {
                self.resources(rt, camp, 50, FULL_BAG)?;
                self.step = if self.way == Way::Pipes {
                    self.party.clone_from(&camp.snapshot.party);
                    Step::Blocked
                } else {
                    Step::Escape
                };
                Action::Wait
            }
            Step::Blocked if page == CampPage::ItemResult => {
                if camp.message != "Cannot be used here!" {
                    return Err("missing blocked TELEPIPE message".into());
                }
                self.resources(rt, camp, 50, FULL_BAG)?;
                self.step = Step::Close;
                Action::Record("telepipe-blocked".into(), 20)
            }
            Step::Blocked => self.select(camp, false)?,
            Step::Close if page == CampPage::Root => {
                self.step = Step::Escape;
                Action::Wait
            }
            Step::Close => Action::Press(Button::Cancel),
            Step::Escape if page == CampPage::TravelReady => {
                self.resources(rt, camp, 46, AFTER_ESCAPE)?;
                Self::location(rt, 0x47, 0x42, Cell::new(30, 45))?;
                self.step = Step::LeaveBasement;
                Action::Record(self.label("hinas-ready", "escapipe-ready"), 20)
            }
            Step::Escape => self.select(camp, true)?,
            Step::LeaveBasement if page == CampPage::TravelReady => Action::Press(Button::Cancel),
            Step::Browse if page == CampPage::TravelTowns => {
                self.resources(rt, camp, 46, AFTER_ESCAPE)?;
                self.step = Step::Cancel;
                Action::Record(self.label("ryuka-browse", "telepipe-browse"), 20)
            }
            Step::Browse => self.select(camp, false)?,
            Step::Cancel if page == CampPage::TravelTowns => Action::Press(Button::Cancel),
            Step::Cancel
                if matches!(
                    (self.way, page),
                    (Way::Techniques, CampPage::AbilityList) | (Way::Pipes, CampPage::ItemList)
                ) =>
            {
                self.resources(rt, camp, 46, AFTER_ESCAPE)?;
                self.step = Step::Select;
                let delay = if self.way == Way::Pipes { 20 } else { 15 };
                Action::Record(self.label("ryuka-cancelled", "telepipe-cancelled"), delay)
            }
            Step::Select if page == CampPage::TravelTowns => {
                let wanted = camp
                    .travel_towns
                    .iter()
                    .position(|place| place.name == "MILE")
                    .ok_or("MILE missing from the visited towns")?;
                select_town(camp.travel_selection, wanted)
            }
            Step::Select if page == CampPage::TravelReady => {
                self.resources(rt, camp, 38, AFTER_CONFIRM)?;
                Self::location(rt, 0x42, 0x47, Cell::new(31, 28))?;
                self.step = Step::Arrive;
                Action::Record(self.label("ryuka-ready", "telepipe-ready"), 20)
            }
            Step::Select => self.select(camp, false)?,
            Step::Arrive if page == CampPage::TravelReady => Action::Press(Button::Speak),
            Step::Save => {
                self.resources(rt, camp, 38, AFTER_CONFIRM)?;
                return Ok(None);
            }
            _ => Action::Wait,
        };
        Ok(Some(action))
    }
}

fn select_town(current: usize, target: usize) -> Action {
    match (current / TOWN_PAGE_ROWS).cmp(&(target / TOWN_PAGE_ROWS)) {
        std::cmp::Ordering::Less => Action::Press(Button::Right),
        std::cmp::Ordering::Greater => Action::Press(Button::Left),
        std::cmp::Ordering::Equal => choose(current, target),
    }
}
