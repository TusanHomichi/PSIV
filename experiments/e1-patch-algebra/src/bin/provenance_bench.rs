//! E4 measurement: the six-mod workload composed onto 1k, 10k and 100k
//! records with provenance off and on. Prints the median of repeated runs
//! (base clone excluded) and exact allocation counts. Run in release.

use kit_patch_spike::compose::{Provenance, compose};
use kit_patch_spike::workload::{self, Counting, Run};
use std::collections::{BTreeMap, BTreeSet};

#[global_allocator]
static ALLOC: Counting = Counting;

const RUNS: usize = 31;

fn median(runs: &mut [Run]) -> u128 {
    runs.sort_by_key(|r| r.nanos);
    runs[runs.len() / 2].nanos
}

fn main() {
    let spec = workload::spec();
    let mods = workload::mods();
    println!("records | mode | median us | allocs | bytes | ledger paths | conflicts");
    for records in [1_000, 10_000, 100_000] {
        let base = workload::base(&spec, records);
        for (mode, on) in [("off", false), ("on", true)] {
            // Warm up once, then measure.
            let _ = workload::measure(&spec, &base, &mods, on);
            let mut runs: Vec<Run> = (0..RUNS)
                .map(|_| workload::measure(&spec, &base, &mods, on))
                .collect();
            let first = runs[0];
            assert!(
                runs.iter()
                    .all(|r| r.allocs == first.allocs && r.bytes == first.bytes),
                "allocation counts are deterministic"
            );
            let nanos = median(&mut runs);
            println!(
                "{records} | {mode} | {:.1} | {} | {} | {} | {}",
                nanos as f64 / 1000.0,
                first.allocs,
                first.bytes,
                first.ledger_paths,
                first.conflicts
            );
        }
    }
    let base = workload::base(&spec, 1_000);
    let composed =
        compose(&spec, &base, &mods, &BTreeSet::new(), Provenance::On).expect("workload composes");
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for c in &composed.conflicts {
        *kinds.entry(format!("{:?}", c.kind)).or_default() += 1;
    }
    println!(
        "load order {:?}; conflicts by kind {kinds:?}",
        composed.order
    );
}
