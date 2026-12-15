//! CLI wrapper for `psiv-gate lock`, delegating admission and reservation
//! policy to `psiv_gate::reservation`.

mod args;
#[cfg(test)]
pub(crate) mod test_holder;

use self::args::Action;
use psiv_gate::admission::LockClass;
use psiv_gate::handoff;
use psiv_gate::locations::LockPaths;
use psiv_gate::reservation::{GateLock, Reservation, budget, cap, check_parent, print_status};
use std::ffi::OsString;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::process::{Command, ExitCode};

fn usage() {
    eprintln!("usage: psiv-gate lock [--gate | status | slots | check-parent]");
    eprintln!(
        "       psiv-gate lock run [--priority] --class CLASS [--slots N] [--log FILE] -- COMMAND..."
    );
    for class in LockClass::ALL {
        let cost = class
            .units_per_holder()
            .map_or_else(|| "exclusive".to_owned(), |n| format!("{n} unit(s)"));
        eprintln!("  {class}  {cost}");
    }
}

/// The client can disappear while we are queued in a blocking flock.
/// Arm the parent-death signal before probing the socket so a client
/// that exited even before exec cannot leave a waiter behind.
fn bind_to_client(socket: i32) -> Result<(), String> {
    use nix::errno::Errno;
    use nix::sys::{
        prctl,
        signal::Signal,
        socket::{MsgFlags, recv},
    };
    prctl::set_pdeathsig(Some(Signal::SIGKILL)).map_err(|e| e.to_string())?;
    handoff::validate_seqpacket_socket(socket).map_err(|e| e.to_string())?;
    // This protocol only sends grants. Consume a stray packet before
    // refusing it so a peer can distinguish EOF from a connection reset.
    match recv(socket, &mut [0u8], MsgFlags::MSG_DONTWAIT) {
        Err(Errno::EAGAIN) => Ok(()),
        Ok(0) => Err("lock client closed the handoff socket".into()),
        Ok(_) => Err("unexpected request on the grant socket".into()),
        Err(e) => Err(format!("invalid handoff socket: {e}")),
    }
}

fn dispatch(action: Action<'_>) -> Result<u8, String> {
    if let Action::GateLock { socket, .. } | Action::Acquire { socket, .. } = &action {
        bind_to_client(*socket)?;
    }
    let paths = LockPaths::current().map_err(|e| e.to_string())?;
    match action {
        Action::Path { gate } => {
            let path = if gate { paths.gate } else { paths.heavy };
            let mut out = io::stdout().lock();
            out.write_all(path.as_os_str().as_bytes())
                .and_then(|_| writeln!(out))
                .map_err(|e| e.to_string())?;
        }
        Action::GateLock { path, wait, socket } => {
            GateLock::acquire_to_socket(&path, wait, socket)?;
        }
        Action::Status => {
            print_status(paths.heavy, cap()?, budget()?).map_err(|e| e.to_string())?
        }
        Action::CheckParent => check_parent(&paths.heavy)?,
        Action::Run { options, argv, log } => {
            psiv_gate::supervise::install().map_err(|error| error.to_string())?;
            let (program, args) = argv.split_first().ok_or("missing command")?;
            return Reservation::run_configured_command(
                &paths.heavy,
                options,
                Command::new(program).args(args),
                log.as_deref(),
                &mut io::stderr(),
            );
        }
        Action::Acquire {
            options,
            gate,
            socket,
        } => Reservation::obtain_for_grant(&paths.heavy, options, gate)?.send(socket)?,
    }
    Ok(0)
}

pub(super) fn main(args: &[OsString]) -> ExitCode {
    if let [key] = args {
        if key == "--help" || key == "-h" {
            usage();
            return ExitCode::SUCCESS;
        }
        if key == "slots" {
            return match cap() {
                Ok(n) => {
                    println!("{n}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::from(2)
                }
            };
        }
    }
    let action = match args::parse(args) {
        Ok(action) => action,
        Err(e) => {
            eprintln!("psiv-gate lock: {e}");
            usage();
            return ExitCode::from(2);
        }
    };
    match dispatch(action) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(2)
        }
    }
}
