//! Evidence predicates for damage captures.

use std::collections::BTreeSet;

use serde_json::Value;

/// Sorted round numbers in which `ability` ran with `kind == "ability"` and at
/// least one target recorded non-null `damage`.
#[must_use]
pub fn observed_rounds(fixture: &Value, ability: i64) -> Vec<i64> {
    let mut found = BTreeSet::new();
    let Some(rounds) = fixture.get("rounds").and_then(Value::as_array) else {
        return Vec::new();
    };
    for round in rounds {
        let Some(round_no) = round.get("round").and_then(Value::as_i64) else {
            continue;
        };
        let Some(actions) = round.get("actions").and_then(Value::as_array) else {
            continue;
        };
        let hit = actions.iter().any(|action| {
            action.get("ability").and_then(Value::as_i64) == Some(ability)
                && action.get("kind").and_then(Value::as_str) == Some("ability")
                && action
                    .get("targets")
                    .and_then(Value::as_array)
                    .is_some_and(|targets| {
                        targets
                            .iter()
                            .any(|t| t.get("damage").is_some_and(|d| !d.is_null()))
                    })
        });
        if hit {
            found.insert(round_no);
        }
    }
    found.into_iter().collect()
}

/// Sorted nonzero ability ids used in any round that are not in `allowed`.
#[must_use]
pub fn out_of_lane(fixture: &Value, allowed: &BTreeSet<i64>) -> Vec<i64> {
    let mut found = BTreeSet::new();
    let Some(rounds) = fixture.get("rounds").and_then(Value::as_array) else {
        return Vec::new();
    };
    for round in rounds {
        let Some(actions) = round.get("actions").and_then(Value::as_array) else {
            continue;
        };
        for action in actions {
            if let Some(ability) = action.get("ability").and_then(Value::as_i64)
                && ability != 0
                && !allowed.contains(&ability)
            {
                found.insert(ability);
            }
        }
    }
    found.into_iter().collect()
}
