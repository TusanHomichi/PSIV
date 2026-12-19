//! CLI entry point for `psiv-oracle sweep route-abilities`.

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use serde_json::{Value, json};

use super::{
    DATA_FILES, Data, LEDGER_REL, PACK_REL, REGISTRY_INPUT, derive, ledger_classes, markdown,
    pattern_scope, sha256_of, stretch_scope, stretches, with_doc_block,
};
use crate::force::read_text_lf;
use crate::host_binary::repo_root;
use crate::paths::join_rel;

/// CLI entry point for `psiv-oracle sweep route-abilities`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let root = repo_root();
    let mut data_dir = join_rel(&root, PACK_REL);
    let mut stretch_name = "zelan-kuran".to_owned();
    let mut map_pattern: Option<String> = None;
    let mut scene_docs: Vec<PathBuf> = Vec::new();
    let mut as_json = false;
    let mut out_path: Option<PathBuf> = None;
    let mut update_doc: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!(
                    "usage: psiv-oracle sweep route-abilities [--data-dir DIR] [--stretch NAME] \
                     [--map-pattern REGEX] [--scene-doc PATH]... [--json] [--out PATH] [--update-doc PATH]"
                );
                return ExitCode::SUCCESS;
            }
            "--data-dir" => {
                if i + 1 >= args.len() {
                    eprintln!("route_abilities: missing value for --data-dir");
                    return ExitCode::from(2);
                }
                i += 1;
                data_dir = PathBuf::from(&args[i]);
            }
            "--stretch" => {
                if i + 1 >= args.len() {
                    eprintln!("route_abilities: missing value for --stretch");
                    return ExitCode::from(2);
                }
                i += 1;
                stretch_name = args[i].clone();
            }
            "--map-pattern" => {
                if i + 1 >= args.len() {
                    eprintln!("route_abilities: missing value for --map-pattern");
                    return ExitCode::from(2);
                }
                i += 1;
                map_pattern = Some(args[i].clone());
            }
            "--scene-doc" => {
                if i + 1 >= args.len() {
                    eprintln!("route_abilities: missing value for --scene-doc");
                    return ExitCode::from(2);
                }
                i += 1;
                scene_docs.push(PathBuf::from(&args[i]));
            }
            "--json" => as_json = true,
            "--out" => {
                if i + 1 >= args.len() {
                    eprintln!("route_abilities: missing value for --out");
                    return ExitCode::from(2);
                }
                i += 1;
                out_path = Some(PathBuf::from(&args[i]));
            }
            "--update-doc" => {
                if i + 1 >= args.len() {
                    eprintln!("route_abilities: missing value for --update-doc");
                    return ExitCode::from(2);
                }
                i += 1;
                update_doc = Some(PathBuf::from(&args[i]));
            }
            other => {
                eprintln!("route_abilities: unknown argument: {other}");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    if !scene_docs.is_empty() && map_pattern.is_none() {
        eprintln!("route_abilities: --scene-doc needs --map-pattern (an explicit scope)");
        return ExitCode::from(2);
    }

    let result: Result<String, String> = (|| {
        let data = Data::load(&data_dir)?;
        let scope = if let Some(ref pattern) = map_pattern {
            pattern_scope(&data, pattern, &scene_docs)?
        } else {
            let map = stretches(&root);
            let stretch = map
                .get(stretch_name.as_str())
                .ok_or_else(|| format!("unknown stretch {stretch_name:?}"))?;
            stretch_scope(stretch, Some(&data))?
        };
        let ledger = ledger_classes(None)?;
        let mut doc = derive(&data, &scope, &ledger)?;
        let obj = doc.as_object_mut().unwrap();
        obj.insert(
            "scope".to_owned(),
            Value::String(map_pattern.clone().unwrap_or(stretch_name)),
        );
        obj.insert("scenes".to_owned(), json!(scope.scenes));
        if let Some(ref out) = out_path {
            let mut paths = scope.inputs.clone();
            paths.push(join_rel(&root, LEDGER_REL));
            for name in DATA_FILES {
                paths.push(join_rel(&data_dir, name));
            }
            let mut hashes = sha256_of(&paths)?;
            if let Some(ref reg_sha) = scope.registry_sha256 {
                hashes.insert(REGISTRY_INPUT.to_owned(), reg_sha.clone());
            }
            obj.insert("source_sha256".to_owned(), json!(hashes));
            if let Some(parent) = out.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)
                    .map_err(|err| format!("creating {}: {err}", parent.display()))?;
            }
            let mut text = serde_json::to_string_pretty(&doc)
                .map_err(|err| format!("serializing output: {err}"))?;
            text.push('\n');
            fs::write(out, text).map_err(|err| format!("writing {}: {err}", out.display()))?;
        }
        let table = markdown(&doc);
        if let Some(ref doc_path) = update_doc {
            let text = read_text_lf(doc_path).map_err(|err| err.to_string())?;
            let updated = with_doc_block(&text, &table)
                .map_err(|err| format!("{}: {err}", doc_path.display()))?;
            fs::write(doc_path, updated)
                .map_err(|err| format!("writing {}: {err}", doc_path.display()))?;
        }
        if as_json {
            serde_json::to_string_pretty(&doc).map_err(|err| format!("serializing JSON: {err}"))
        } else {
            Ok(table)
        }
    })();

    match result {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("route_abilities: {err}");
            ExitCode::from(2)
        }
    }
}
