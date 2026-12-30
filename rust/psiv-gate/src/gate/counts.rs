//! Parse Cargo's per-binary test result lines.
//! Missing output and a reported zero are different evidence.

use regex::Regex;
use serde::Serialize;
use std::sync::LazyLock;
use std::{fmt, io};

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub(super) enum Counts {
    Other {},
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
            "test" => cargo(&String::from_utf8_lossy(log))?,
            _ => Self::Other {},
        })
    }

    pub fn reported(&self) -> bool {
        !matches!(self, Self::Other {})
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
