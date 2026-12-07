#![forbid(unsafe_code)]

use serde_json::{Value, json};
use std::io::{self, Read};
use std::process::ExitCode;

fn read_stdin() -> Result<String, String> {
    let mut text = String::new();
    io::stdin()
        .read_to_string(&mut text)
        .map_err(|error| error.to_string())?;
    Ok(text)
}

fn run_memory() -> ExitCode {
    let result = read_stdin()
        .and_then(|text| serde_json::from_str::<Value>(&text).map_err(|error| error.to_string()));
    match result {
        Ok(request) => {
            println!("{}", psiv_native_verify::memory_verdict::evaluate(request));
            ExitCode::SUCCESS
        }
        Err(error) => {
            let message = format!("invalid memory policy JSON: {error}");
            eprintln!("psiv-native-verify memory: {message}");
            println!("{}", json!({"error": message}));
            ExitCode::from(2)
        }
    }
}

fn run_native() -> ExitCode {
    let result = read_stdin()
        .and_then(|text| serde_json::from_str::<Value>(&text).map_err(|e| e.to_string()))
        .and_then(|request| {
            if request["operation"] == "identity" {
                Ok(psiv_native_verify::identity::build_inputs())
            } else {
                psiv_native_verify::exchange(&request)
            }
        });
    match result {
        Ok(value) => {
            println!("{value}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!("{}", json!({"error":error}));
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => run_native(),
        [mode] if mode == "memory" => run_memory(),
        _ => {
            eprintln!("usage: psiv-native-verify [memory]");
            ExitCode::from(2)
        }
    }
}
