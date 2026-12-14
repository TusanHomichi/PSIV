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
            println!("{}", json!({"error": error}));
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        eprintln!("usage: psiv-native-verify");
        return ExitCode::from(2);
    }
    run_native()
}
