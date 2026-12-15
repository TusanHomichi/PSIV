use std::process::ExitCode;

use psiv_campaign::route::{Objective, Route, Step};

use super::{USAGE, create_new_file, read_route};

/// Build the ordinary-input route used by the shared Zema and alarm checks.
/// The 80 neutral frames let the doorway finish fading in before walking
/// across the alarm trigger. They belong to the capture route only.
fn prefix(mut route: Route) -> Result<Route, String> {
    if route.start.is_some() {
        return Err("presentation route requires a New Game start".to_owned());
    }
    let mut chapters = route
        .chapters
        .iter()
        .enumerate()
        .filter(|(_, chapter)| chapter.id == "bioplant-elevators");
    let Some((index, _)) = chapters.next() else {
        return Err("route lacks bioplant-elevators".to_owned());
    };
    if chapters.next().is_some() {
        return Err("route repeats bioplant-elevators".to_owned());
    }

    route.chapters.truncate(index + 1);
    let chapter = &mut route.chapters[index];
    let mut doorways = chapter
        .objectives
        .windows(2)
        .enumerate()
        .filter(|(_, pair)| {
            matches!(pair[0].objective, Objective::GoToMap { map: 0xa3, .. })
                && matches!(pair[1].objective, Objective::GoToMap { map: 0xa4, .. })
        });
    let Some((doorway, _)) = doorways.next() else {
        return Err("expected consecutive BioPlant arrivals on maps $A3 and $A4".to_owned());
    };
    if doorways.next().is_some() {
        return Err("ambiguous BioPlant doorway".to_owned());
    }
    chapter.id = "bioplant-alarm".to_owned();
    chapter.closing.clear();
    chapter.objectives.truncate(doorway + 2);
    chapter.objectives.insert(
        doorway + 1,
        Step {
            objective: Objective::Wait {
                frames: 80,
                opens: Vec::new(),
            },
            verify: false,
            note: None,
        },
    );
    Ok(route)
}

pub(super) fn prepare(args: &[String]) -> Result<ExitCode, String> {
    let [main, out] = args else {
        return Err(USAGE.to_owned());
    };
    let route = prefix(read_route(main)?)?;
    let text = serde_json::to_string_pretty(&route).map_err(|error| error.to_string())?;
    create_new_file(out.as_ref(), &(text + "\n"))?;
    Ok(ExitCode::SUCCESS)
}
