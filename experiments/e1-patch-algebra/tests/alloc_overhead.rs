//! E4: provenance costs nothing per untouched base field. The same mod
//! stack composed onto a 1k-record and a 100k-record base must cost exactly
//! the same extra allocations when the ledger is on. Counts only, no timing.

use kit_patch_spike::workload::{self, Counting};

#[global_allocator]
static ALLOC: Counting = Counting;

#[test]
fn provenance_overhead_is_independent_of_base_size() {
    let spec = workload::spec();
    let mods = workload::mods();
    let mut rows = Vec::new();
    for records in [1_000, 100_000] {
        let base = workload::base(&spec, records);
        let off = workload::measure(&spec, &base, &mods, false);
        let on = workload::measure(&spec, &base, &mods, true);
        println!(
            "{records} records: off {} allocs / {} B, on {} allocs / {} B, overhead {} allocs / {} B, {} ledger paths, {} conflicts",
            off.allocs,
            off.bytes,
            on.allocs,
            on.bytes,
            on.allocs - off.allocs,
            on.bytes - off.bytes,
            on.ledger_paths,
            on.conflicts,
        );
        assert_eq!(off.ledger_paths, 0);
        assert!(
            on.conflicts > 0 && on.ledger_paths > 0,
            "workload exercises the ledger"
        );
        rows.push((off, on));
    }
    let [(off_small, on_small), (off_large, on_large)] = rows[..] else {
        unreachable!()
    };
    assert_eq!(
        on_small.allocs - off_small.allocs,
        on_large.allocs - off_large.allocs,
        "allocation overhead"
    );
    assert_eq!(
        on_small.bytes - off_small.bytes,
        on_large.bytes - off_large.bytes,
        "byte overhead"
    );
    assert_eq!(on_small.ledger_paths, on_large.ledger_paths);
    assert_eq!(on_small.conflicts, on_large.conflicts);
}
