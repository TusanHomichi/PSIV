//! What flake.nix's asset-free Python checks execute.
//!
//! burrow's negative check runs a change's test files on its base, and finds
//! the check that runs a test file through that check's `passthru.testFiles`.
//! That map is right only where it is what the check executes:
//!
//! - `platform-tests`' single `python3 -m unittest` command takes the shared
//!   `platformTests` list as its only argument, the list its
//!   `passthru.testFiles` is derived from (`platform_tests`; that derivation
//!   itself is not read);
//! - `gate-tests` names the modules it discovers directly and the adapter
//!   suites they run (`gate_test_files`).
//!
//! Both read the flake with the Nix lexer: a comment is no entry, and the
//! command's interpolation is read as code. `tests/flake_coverage.rs` holds
//! the committed flake to both; no `psiv-check` command runs them.

use crate::lex::nix::{self, Token};

/// The file that defines the checks.
pub const FLAKE: &str = "flake.nix";
/// The check that runs the native platform verdicts' Python tests.
pub const PLATFORM_CHECK: &str = "platform-tests";
/// The shared list of modules `platform-tests` runs.
pub const PLATFORM_LIST: &str = "platformTests";
/// The command `platform-tests` runs its modules with.
pub const UNITTEST: [&str; 3] = ["python3", "-m", "unittest"];
/// The interpolation that must be the command's only argument: the shared
/// list, joined by spaces.
pub const SHARED_LIST: &str = "lib.concatStringsSep \" \" platformTests";
/// The check that runs the gate's own Python tests.
pub const GATE_CHECK: &str = "gate-tests";
/// The attribute that names the files a check runs.
pub const TEST_FILES: [&str; 2] = ["passthru", "testFiles"];

type Tokens<'t> = [(usize, Token<'t>)];

/// A check the flake builds as `NAME = COMMAND "drv" { ATTRS } ''SCRIPT''`
/// (`pkgs.runCommand` and its kin): the tokens inside its attribute set, and
/// its script's content.
struct RunCommand<'a, 't> {
    attrs: &'a Tokens<'t>,
    script: &'t str,
}

fn lex(flake: &str) -> Result<Vec<(usize, Token<'_>)>, String> {
    nix::tokens(flake).map_err(|error| format!("{FLAKE}: does not lex: {error}"))
}

/// The check bound to `name`, the first such binding.
fn run_command<'a, 't>(tokens: &'a Tokens<'t>, name: &str) -> Result<RunCommand<'a, 't>, String> {
    let shape = || format!("{FLAKE}: no {name} = <command> \"<name>\" {{ ... }} ''<script>''");
    let start = tokens
        .windows(2)
        .position(|pair| pair[0].1 == Token::Ident(name) && pair[1].1 == Token::Punct('='))
        .ok_or_else(shape)?;
    let rest = &tokens[start + 2..];
    let open = rest
        .iter()
        .position(|(_, token)| matches!(token, Token::Punct('{' | ';')))
        .filter(|&at| rest[at].1 == Token::Punct('{'))
        .ok_or_else(shape)?;
    let mut depth = 0usize;
    for (at, (_, token)) in rest.iter().enumerate().skip(open) {
        match token {
            Token::Punct('{') => depth += 1,
            Token::Punct('}') => {
                depth -= 1;
                if depth == 0 {
                    return match rest.get(at + 1) {
                        Some(&(_, Token::Str(script))) => Ok(RunCommand {
                            attrs: &rest[open + 1..at],
                            script,
                        }),
                        _ => Err(shape()),
                    };
                }
            }
            _ => {}
        }
    }
    Err(shape())
}

/// The flake runs unittest directly on one line. Require the command at
/// the start of the line so a shell comment or echo cannot stand in for it.
fn unittest_arguments(line: &str) -> Option<&str> {
    let mut rest = line.trim();
    for word in UNITTEST {
        rest = rest.strip_prefix(word)?;
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            return None;
        }
        rest = rest.trim_start();
    }
    Some(rest)
}

/// The modules `platform-tests` runs: the `platformTests` list, once the
/// check's script runs `python3 -m unittest` on that list alone
/// (`${SHARED_LIST}`, compared as code). An error names what is wrong: no
/// such check, command or list, or a command that runs anything else.
pub fn platform_tests(flake: &str) -> Result<Vec<&str>, String> {
    let tokens = lex(flake)?;
    let check = run_command(&tokens, PLATFORM_CHECK)?;
    let mut commands = check.script.lines().filter_map(unittest_arguments);
    let command = UNITTEST.join(" ");
    let argument = commands
        .next()
        .ok_or_else(|| format!("{FLAKE}: {PLATFORM_CHECK} never runs {command}"))?;
    // Keep the braces in the token stream. Two adjacent interpolations
    // have an extra closing brace and opener between their expressions.
    let shared = format!("${{{SHARED_LIST}}}");
    if commands.next().is_some()
        || !argument.starts_with("${")
        || !argument.ends_with('}')
        || lex(argument)? != lex(&shared)?
    {
        return Err(format!(
            "{FLAKE}: {PLATFORM_CHECK} must run {command} on {shared} alone, the list its {} is derived from",
            TEST_FILES.join(".")
        ));
    }
    nix::string_list(&tokens, &[PLATFORM_LIST])
        .ok_or_else(|| format!("{FLAKE}: no {PLATFORM_LIST} = [ ... ] list"))
}

/// The file of the Python module `name` (`tests.{name}` is
/// `tests/{name}.py`), as the flake derives `platform-tests`'
/// `passthru.testFiles` from `platformTests`.
pub fn module_file(name: &str) -> String {
    format!("{}.py", name.replace('.', "/"))
}

/// The files `gate-tests`' `passthru.testFiles` names. An error when the
/// flake has no such check, or its attribute set no such list.
pub fn gate_test_files(flake: &str) -> Result<Vec<&str>, String> {
    let tokens = lex(flake)?;
    let check = run_command(&tokens, GATE_CHECK)?;
    nix::string_list(check.attrs, &TEST_FILES)
        .ok_or_else(|| format!("{FLAKE}: {GATE_CHECK} has no {} list", TEST_FILES.join(".")))
}
