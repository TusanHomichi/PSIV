//! Emit progress and publish the same verdict for both capture backends.

use std::io::Write;
use std::path::Path;

use crate::run_root::RunRootRecord;

use super::super::bevy::BevyReceiptProvenance;
use super::super::provenance::{CertifyReceipt, display_path, publish_cancellable, write_receipt};
use super::super::verify::{PairCaptureReport, evaluate_pair};
use super::{
    CaptureBackendKind, CertificationPlan, EXIT_FAIL, EXIT_OK, ExecutionOutcome, GitProvenance,
    ProgressMode, emit_line, format_stop_signal, signal_exit_code, stopped_signal,
};

pub(crate) fn interrupted_outcome(
    plan: &CertificationPlan<'_>,
    launches: usize,
    sig: u8,
) -> ExecutionOutcome {
    let verdicts = plan
        .pairs
        .iter()
        .filter_map(|pair| {
            evaluate_pair(
                pair,
                &PairCaptureReport {
                    oracle_error: None,
                    captured: None,
                },
            )
            .ok()
        })
        .collect();
    ExecutionOutcome {
        verdicts,
        planned_launches: launches,
        executed_launches: 0,
        workers: 0,
        oracle_s: 0.0,
        capture_s: 0.0,
        completed_captures: 0,
        scheduled_captures: plan.pairs.len(),
        interrupted: Some(format_stop_signal(sig)),
    }
}

pub(crate) struct CertifyFinishContext<'a> {
    pub progress: ProgressMode,
    pub root: &'a Path,
    pub receipt: &'a Path,
    pub plan: &'a CertificationPlan<'a>,
    pub jobs: usize,
    pub provenance: GitProvenance,
    pub backend: CaptureBackendKind,
    pub run_root: Option<RunRootRecord>,
    pub bevy: Option<BevyReceiptProvenance>,
    pub stop_sig: Option<u8>,
}

pub(crate) fn finish_certify_run(ctx: CertifyFinishContext<'_>, outcome: &ExecutionOutcome) -> u8 {
    let CertifyFinishContext {
        progress,
        root,
        receipt,
        plan,
        jobs,
        provenance,
        backend,
        run_root,
        bevy,
        stop_sig,
    } = ctx;
    emit_line(
        progress,
        true,
        &format!(
            "certify: [oracle] prepared {}/{} pairs ({} s)",
            outcome.scheduled_captures,
            plan.pairs.len(),
            outcome.oracle_s
        ),
    );
    emit_line(
        progress,
        true,
        &format!(
            "certify: [captures] completed {}/{} captures in {} launch(es) ({} s)",
            outcome.completed_captures,
            outcome.scheduled_captures,
            outcome.executed_launches,
            outcome.capture_s
        ),
    );

    for verdict in &outcome.verdicts {
        let status = if verdict.pass { "PASS" } else { "FAIL" };
        let rmse = verdict.rmse.as_deref().unwrap_or("None");
        let line = match &verdict.error {
            Some(err) if !err.is_empty() => {
                format!("{:<13} {status} rmse={rmse} {err}", verdict.pair)
            }
            _ => format!("{:<13} {status} rmse={rmse}", verdict.pair),
        };
        emit_line(progress, false, &line);
    }

    let final_stop_sig = stop_sig.or_else(stopped_signal);
    let interrupted = match final_stop_sig {
        Some(sig) => Some(format_stop_signal(sig)),
        None => outcome.interrupted.clone(),
    };

    let mut receipt_record = CertifyReceipt {
        backend,
        git: provenance,
        jobs,
        launches: outcome.planned_launches,
        oracle_s: outcome.oracle_s,
        capture_s: outcome.capture_s,
        interrupted: interrupted.clone(),
        run_root,
        bevy,
        pairs: outcome.verdicts.clone(),
    };
    let write = |record: &CertifyReceipt| write_receipt(receipt, record);
    let cancel = || stopped_signal().map(format_stop_signal);
    if let Err(error) = publish_cancellable(
        &mut receipt_record,
        cancel,
        |record, reason| record.interrupted = Some(reason),
        write,
    ) {
        let _ = writeln!(crate::output::stderr(), "certify: {error}");
        return match final_stop_sig {
            Some(sig) => signal_exit_code(sig),
            None => EXIT_FAIL,
        };
    }

    let receipt_disp = display_path(receipt, root);
    if let Some(stopped) = &receipt_record.interrupted {
        emit_line(
            progress,
            false,
            &format!(
                "certify: interrupted ({stopped}); {}/{} captures finished; receipt={receipt_disp}",
                outcome.completed_captures, outcome.scheduled_captures
            ),
        );
        return match final_stop_sig {
            Some(sig) => signal_exit_code(sig),
            None => EXIT_FAIL,
        };
    }

    let passed = outcome.passed_count();
    let total = outcome.verdicts.len();
    emit_line(
        progress,
        false,
        &format!(
            "certify: {passed}/{total} pairs at 0.000000; captures {} s in {} launch(es) on {jobs} worker(s), oracle frames {} s; receipt={receipt_disp}",
            outcome.capture_s, outcome.planned_launches, outcome.oracle_s
        ),
    );

    // A reader may stop draining stdout while the last progress line is being written.
    if let Some(sig) = stopped_signal() {
        receipt_record.interrupted = Some(format_stop_signal(sig));
        if let Err(error) = write(&receipt_record) {
            let _ = writeln!(crate::output::stderr(), "certify: {error}");
        }
        return signal_exit_code(sig);
    }

    if outcome.all_passed() {
        EXIT_OK
    } else {
        EXIT_FAIL
    }
}
