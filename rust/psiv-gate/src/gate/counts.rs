//! Parse only the suite's closing lines or Cargo's per-binary result lines.
//! Missing output and a reported zero are different evidence.

use regex::Regex;
use serde::Serialize;
use std::sync::LazyLock;
use std::{fmt, io};

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub(super) enum Counts {
    Other {},
    Python {
        tests_run: Option<u64>,
        failures: Option<u64>,
        errors: Option<u64>,
        skipped: Option<u64>,
        status: Option<&'static str>,
    },
    Cargo {
        passed: Option<u64>,
        failed: Option<u64>,
        ignored: Option<u64>,
        suites: usize,
    },
}

impl Counts {
    pub fn parse(name: &str, log: &[u8]) -> io::Result<Self> {
        Ok(match name {
            "suite" | "quick" => python(&String::from_utf8_lossy(log)),
            "test" => cargo(&String::from_utf8_lossy(log))?,
            _ => Self::Other {},
        })
    }

    pub fn reported(&self) -> bool {
        !matches!(self, Self::Other {})
    }
}

fn python(text: &str) -> Counts {
    static RAN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^Ran ([0-9]+) tests? in ").unwrap());
    static STATUS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^(OK|FAILED)(?: \((.*)\))?[ \t\r]*$").unwrap());
    let tests_run = RAN
        .captures_iter(text)
        .last()
        .and_then(|m| m[1].parse().ok());
    let last = STATUS.captures_iter(text).last();
    let metric = |key| {
        let line = last.as_ref()?;
        let listed = line.get(2).map_or("", |v| v.as_str());
        Some(
            listed
                .split(',')
                .filter_map(|entry| {
                    let (name, value) = entry.trim().split_once('=')?;
                    if name == key && value.bytes().all(|b| b.is_ascii_digit()) {
                        value.parse().ok()
                    } else {
                        None
                    }
                })
                .next_back()
                .unwrap_or(0),
        )
    };
    Counts::Python {
        tests_run,
        failures: metric("failures"),
        errors: metric("errors"),
        skipped: metric("skipped"),
        status: last
            .as_ref()
            .map(|m| if &m[1] == "OK" { "OK" } else { "FAILED" }),
    }
}

fn cargo(text: &str) -> io::Result<Counts> {
    static RESULT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^test result: \S+\. ([0-9]+) passed; ([0-9]+) failed; ([0-9]+) ignored;")
            .unwrap()
    });
    let mut suites = 0;
    let mut totals = [0u64; 3];
    for result in RESULT.captures_iter(text) {
        suites += 1;
        for (index, total) in totals.iter_mut().enumerate() {
            let count = result[index + 1].parse().map_err(io::Error::other)?;
            *total = total
                .checked_add(count)
                .ok_or_else(|| io::Error::other("Cargo test total overflow"))?;
        }
    }
    let [passed, failed, ignored] = totals.map(|v| (suites > 0).then_some(v));
    Ok(Counts::Cargo {
        passed,
        failed,
        ignored,
        suites,
    })
}

impl fmt::Display for Counts {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Other {} => Ok(()),
            Self::Python {
                tests_run,
                status: None,
                ..
            } => {
                let ran = tests_run.map_or_else(|| "?".into(), |n| n.to_string());
                write!(out, "Ran {ran} tests, no OK/FAILED line")
            }
            Self::Python {
                tests_run,
                failures,
                errors,
                skipped,
                ..
            } => {
                let ran = tests_run.map_or_else(|| "None".into(), |n| n.to_string());
                write!(
                    out,
                    "Ran {ran} tests, failures={}, errors={}, skipped={}",
                    failures.unwrap_or_default(),
                    errors.unwrap_or_default(),
                    skipped.unwrap_or_default()
                )
            }
            Self::Cargo {
                passed: Some(p),
                failed: Some(f),
                ignored: Some(i),
                suites,
            } => write!(
                out,
                "passed={p}, failed={f}, ignored={i} over {suites} suites"
            ),
            Self::Cargo { .. } => write!(out, "no test result: line"),
        }
    }
}
