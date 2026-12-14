//! Only lock options need to be text. The command following `--` and
//! path arguments stay byte-for-byte unchanged on Unix.
use std::{
    ffi::{OsStr, OsString},
    os::fd::RawFd,
    path::PathBuf,
};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Action<'a> {
    Path {
        gate: bool,
    },
    Status,
    CheckParent,
    GateLock {
        path: PathBuf,
        wait: bool,
        socket: RawFd,
    },
    Run {
        options: Request<'a>,
        log: Option<PathBuf>,
        argv: &'a [OsString],
    },
    Acquire {
        options: Request<'a>,
        gate: bool,
        socket: RawFd,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Request<'a> {
    pub class: &'a str,
    pub priority: bool,
    pub slots: usize,
}

pub(super) fn parse(args: &[OsString]) -> Result<Action<'_>, &'static str> {
    let (cmd, tail) = match args.split_first() {
        None => return Ok(Action::Path { gate: false }),
        Some((arg, tail)) => (arg.to_str().ok_or("invalid lock command")?, tail),
    };
    let (mut flags, argv, socket) = match cmd {
        "--gate" if tail.is_empty() => return Ok(Action::Path { gate: true }),
        "check-parent" if tail.is_empty() => return Ok(Action::CheckParent),
        "status" if tail.is_empty() => return Ok(Action::Status),
        "run" => {
            let at = tail
                .iter()
                .position(|v| v == "--")
                .ok_or("run needs -- COMMAND")?;
            let argv = &tail[at + 1..];
            if argv.is_empty() || argv[0].is_empty() {
                return Err("run needs -- COMMAND");
            }
            (&tail[..at], argv, None)
        }
        "acquire" | "gate-lock" => {
            let (last, flags) = tail.split_last().ok_or("missing handoff socket")?;
            let fd = last
                .to_str()
                .and_then(|s| s.parse::<RawFd>().ok())
                .filter(|x| *x >= 3)
                .ok_or("invalid handoff socket")?;
            if cmd == "gate-lock" {
                let (wait, path) = match flags {
                    [key, file] if key == "--lock-file" => (false, file),
                    [key, file, opt] if key == "--lock-file" && opt == "--wait" => (true, file),
                    _ => return Err("gate-lock requires --lock-file FILE [--wait] socket"),
                };
                if path.is_empty() || path.as_encoded_bytes().starts_with(b"-") {
                    return Err("missing gate lock path");
                }
                return Ok(Action::GateLock {
                    path: path.into(),
                    wait,
                    socket: fd,
                });
            }
            (flags, [].as_slice(), Some(fd))
        }
        _ => return Err("unknown lock command or extra argument"),
    };
    let (mut class, mut log, mut slots, mut priority, mut gate) = (None, None, None, false, false);
    while let Some((arg, rest)) = flags.split_first() {
        flags = rest;
        let (key, inline) = match arg.to_str().ok_or("invalid lock option")? {
            "--priority" => {
                priority = true;
                continue;
            }
            "--gate" if socket.is_some() => {
                gate = true;
                continue;
            }
            word => match word.split_once('=') {
                Some((k, v)) => (k, Some(OsStr::new(v))),
                None => (word, None),
            },
        };
        let value = if let Some(value) = inline {
            value
        } else {
            let (value, rest) = flags.split_first().ok_or("missing option value")?;
            if value.as_encoded_bytes().starts_with(b"-") {
                return Err("missing option value");
            }
            flags = rest;
            value.as_os_str()
        };
        if value.is_empty() {
            return Err("empty option value");
        }
        match key {
            "--class" if class.is_none() => class = Some(value.to_str().ok_or("invalid class")?),
            "--log" if socket.is_none() && log.is_none() => log = Some(PathBuf::from(value)),
            "--slots" if slots.is_none() => {
                let n = value
                    .to_str()
                    .and_then(|v| v.parse::<usize>().ok())
                    .filter(|&v| v > 0)
                    .ok_or("expected positive --slots")?;
                slots = Some(n)
            }
            _ => return Err("unknown or repeated lock option"),
        }
    }
    let class = class.ok_or("missing --class")?;
    if slots.is_some() && class != "godot" {
        return Err("--slots needs --class godot");
    }
    if gate && class != "exclusive" {
        return Err("the full gate requires an exclusive lock");
    }
    let options = Request {
        class,
        priority,
        slots: slots.unwrap_or(1),
    };
    Ok(if let Some(socket) = socket {
        Action::Acquire {
            options,
            gate,
            socket,
        }
    } else {
        Action::Run { options, log, argv }
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn gate_lock_requires_a_file_and_socket_and_accepts_only_wait() {
        for wait in [false, true] {
            let path = OsString::from("build with spaces/gate/.lock");
            let mut args = vec!["gate-lock".into(), "--lock-file".into(), path.clone()];
            if wait {
                args.push("--wait".into());
            }
            args.push("15".into());
            assert_eq!(
                parse(&args),
                Ok(Action::GateLock {
                    path: path.into(),
                    wait,
                    socket: 15
                })
            );
        }
        for args in [
            "gate-lock",
            "gate-lock 9",
            "gate-lock --lock-file 9",
            "gate-lock --lock-file --wait 9",
            "gate-lock --lock-file path two",
            "gate-lock --lock-file path 2",
            "gate-lock --lock-file path -1",
            "gate-lock --lock-file path --priority 9",
            "gate-lock --lock-file path --wait --wait 9",
        ] {
            let values: Vec<_> = args.split_whitespace().map(OsString::from).collect();
            assert!(parse(&values).is_err(), "{args}");
        }
    }

    #[test]
    fn run_preserves_paths_and_all_child_arguments() {
        let path = OsString::from_vec(b"logs/\xff with spaces".to_vec());
        let child = OsString::from_vec(b"run-\xfe".to_vec());
        let args = [
            "run".into(),
            "--log".into(),
            path.clone(),
            "--class=godot".into(),
            "--priority".into(),
            "--slots".into(),
            "2".into(),
            "--".into(),
            child,
            "--".into(),
            "--class".into(),
        ];
        let action = parse(&args).unwrap();
        assert_eq!(
            action,
            Action::Run {
                options: Request {
                    class: "godot",
                    priority: true,
                    slots: 2
                },
                log: Some(path.into()),
                argv: &args[8..]
            }
        );
    }

    #[test]
    fn refuse_before_opening_logs_or_reserving_slots() {
        for line in [
            "run --class build --log -- touch file",
            "run --log a --class --priority -- touch file",
            "run --slots 1 --class build -- sh",
            "run --slots 0 --class godot -- sh",
            "run --class godot --",
            "run -- sh",
            "run --gate --class exclusive -- sh",
            "acquire --class godot --gate 3",
            "acquire --class exclusive 1",
            "acquire --class build --log path 5",
            "status --gate",
            "check-parent extra",
        ] {
            let args = line
                .split_whitespace()
                .map(OsString::from)
                .collect::<Vec<_>>();
            assert!(parse(&args).is_err(), "{line}");
        }
    }
}
