//! Inspect the remaining Python command clients on logical lines. Use the
//! repository lexer so comments, continuations and quoted names have the
//! same meaning here and in the other Python source checks.

use std::collections::BTreeSet;

use super::{bare_engine, path_flag};
use crate::lex::python::{Kind, Token, statements, token_lines, tokens_with_docs};

const BUILDERS: &[&str] = &["godot", "tools.godot"];
const PREPARE: &[&str] = &["prepare", "create_run_root"];
const RESOLVERS: &[&str] = &["resolve", "find", "check", "ENV"];
const STARTERS: &[&str] = &[
    "run",
    "Popen",
    "call",
    "check_call",
    "check_output",
    "execv",
    "execvp",
    "execve",
    "execl",
    "execlp",
    "spawnv",
    "spawnvp",
    "system",
    "popen",
];

/// Statement and expression keywords that can precede a tuple or list
/// operand rather than name a call.
const STATEMENT_KEYWORDS: &[&str] = &[
    "return", "yield", "if", "elif", "else", "while", "with", "raise", "except", "case", "match",
    "del", "in", "for", "not", "and", "or", "is", "as", "assert", "await", "lambda", "from",
    "import",
];

fn name(token: &Token) -> &str {
    match &token.kind {
        Kind::Op(value) | Kind::Name(value) => value,
        _ => "",
    }
}

fn string(token: &Token) -> Option<&str> {
    match &token.kind {
        Kind::Str { spelling, .. } => Some(spelling),
        _ => None,
    }
}

/// A dotted module, attribute or imported name. Literal tokens are never
/// identifiers, even when their spelling would be a valid variable name.
fn dotted(tokens: &[Token]) -> String {
    tokens.iter().map(name).collect()
}

fn imports(tokens: &[Token], mut visit: impl FnMut(&str, &str, &str)) {
    let Some(at) = tokens.iter().position(|t| name(t) == "import") else {
        return;
    };
    let module = tokens[..at]
        .iter()
        .rposition(|t| name(t) == "from")
        .map_or_else(String::new, |i| dotted(&tokens[i + 1..at]));
    for item in tokens[at + 1..].split(|t| name(t) == ",") {
        let item = if item.first().is_some_and(|t| name(t) == "(") {
            &item[1..]
        } else {
            item
        };
        let item = if item.last().is_some_and(|t| name(t) == ")") {
            &item[..item.len() - 1]
        } else {
            item
        };
        if item.is_empty() {
            continue;
        }
        let sep = item
            .iter()
            .position(|t| name(t) == "as")
            .unwrap_or(item.len());
        let target = dotted(&item[..sep]);
        let alias = item.get(sep + 1).map_or(target.as_str(), name);
        visit(module.trim_start_matches('.'), &target, alias);
    }
}

/// A named callee or attribute owner, including a parenthesized dotted
/// expression. A prior call's arguments cannot supply its result's name.
fn target(tokens: &[Token]) -> Option<(usize, String)> {
    let end = tokens.len().checked_sub(1)?;
    let (begin, leaf) = match &tokens[end].kind {
        Kind::Name(id) => (end, id.clone()),
        Kind::Op(op) if op == ")" => {
            let mut depth = 1;
            let open = tokens[..end].iter().rposition(|t| {
                match name(t) {
                    ")" => depth += 1,
                    "(" => depth -= 1,
                    _ => {}
                }
                depth == 0
            })?;
            let (0, inner) = target(&tokens[open + 1..end])? else {
                return None;
            };
            (open, inner)
        }
        _ => return None,
    };
    if begin >= 2 && name(&tokens[begin - 1]) == "." {
        let (start, prefix) = target(&tokens[..begin - 1])?;
        Some((start, format!("{prefix}.{leaf}")))
    } else {
        Some((begin, leaf))
    }
}

#[derive(Default)]
struct Builders {
    functions: BTreeSet<String>,
    modules: BTreeSet<String>,
}

impl Builders {
    fn collect<'a>(lines: impl Iterator<Item = &'a [Token]>) -> Self {
        let mut builders = Self::default();
        for line in lines {
            for statement in statements(line) {
                imports(statement, |module, item, alias| {
                    if BUILDERS.contains(&module) {
                        if PREPARE.contains(&item) {
                            builders.functions.insert(alias.to_owned());
                        } else if item == "*" {
                            builders
                                .functions
                                .extend(PREPARE.iter().map(|f| f.to_string()));
                        }
                    }
                    if (module == "tools" && item == "godot")
                        || (module.is_empty() && BUILDERS.contains(&item))
                    {
                        builders.modules.insert(alias.to_owned());
                    }
                });
            }
        }
        builders
    }

    fn prepares(&self, called: &str) -> bool {
        self.functions.contains(called)
            || called.rsplit_once('.').is_some_and(|(owner, action)| {
                self.modules.contains(owner) && PREPARE.contains(&action)
            })
    }
}

pub(super) fn python_prepares(text: &str) -> Result<bool, String> {
    let lines: Vec<_> = token_lines(text)?.collect();
    let builders = Builders::collect(lines.iter().map(Vec::as_slice));
    Ok(lines.iter().any(|line| {
        line.iter().enumerate().any(|(i, t)| {
            name(t) == "(" && target(&line[..i]).is_some_and(|(_, f)| builders.prepares(&f))
        })
    }))
}

/// Top-level arguments inside an opening delimiter, skipping commas inside
/// nested expressions. Used for cwd, executable lookup and bare commands.
fn arguments(tokens: &[Token]) -> Vec<&[Token]> {
    let mut args = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    for (i, t) in tokens.iter().enumerate() {
        match name(t) {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" if depth > 0 => depth -= 1,
            ")" | "]" | "}" | "," if depth == 0 => {
                if i > start {
                    args.push(&tokens[start..i]);
                }
                if name(t) != "," {
                    break;
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    args
}

/// Decode escapes that can spell a command or option. The lexer retains
/// source spellings for path and documentation checks.
fn decode(t: &Token, out: &mut String) -> Option<()> {
    let Kind::Str { spelling, raw, .. } = &t.kind else {
        return None;
    };
    if *raw || !spelling.contains('\\') {
        out.push_str(spelling);
        return Some(());
    }
    let mut chars = spelling.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let esc = chars.next()?;
        match esc {
            'x' | 'u' | 'U' => {
                let digits = match esc {
                    'x' => 2,
                    'u' => 4,
                    _ => 8,
                };
                let mut code = 0;
                for _ in 0..digits {
                    code = code * 16 + chars.next()?.to_digit(16)?;
                }
                out.push(char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER));
            }
            '0'..='7' => {
                let mut code = esc.to_digit(8)?;
                for _ in 0..2 {
                    if let Some(d) = chars.next_if(|x| x.is_digit(8)) {
                        code = code * 8 + d.to_digit(8)?;
                    }
                }
                out.push(char::from_u32(code)?);
            }
            '\n' => {}
            't' | 'r' | 'n' | 'f' | 'v' | 'b' | 'a' => out.push(' '),
            '\\' | '"' | '\'' => out.push(esc),
            _ => {
                out.push('\\');
                out.push(esc);
            }
        }
    }
    Some(())
}

fn literal(mut arg: &[Token]) -> Option<String> {
    while arg.len() >= 2 && name(&arg[0]) == "(" && name(arg.last()?) == ")" {
        arg = &arg[1..arg.len() - 1];
    }
    let mut value = String::new();
    for token in arg {
        decode(token, &mut value)?;
    }
    Some(value)
}

fn starts_command(arg: &[Token]) -> bool {
    literal(arg).is_some_and(|s| s.rsplit('/').next() == Some("godot"))
}

/// The first item of a bare tuple can precede a comma in a return,
/// expression or assignment, with no opening parenthesis.
fn bare_tuple(tokens: &[Token]) -> bool {
    let mut depth: usize = 0;
    let mut start = 0;
    for (i, t) in tokens.iter().enumerate() {
        match name(t) {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            "return" | "yield" | "=" | ":" if depth == 0 => start = i + 1,
            "," if depth == 0 => return starts_command(&tokens[start..i]),
            _ => {}
        }
    }
    false
}

/// A `[` after a primary expression is a subscript, not a list literal.
fn subscript(before: &[Token]) -> bool {
    match before.last().map(|token| &token.kind) {
        Some(Kind::Name(ident)) => {
            !STATEMENT_KEYWORDS.contains(&ident.as_str())
                || before
                    .len()
                    .checked_sub(2)
                    .is_some_and(|at| name(&before[at]) == ".")
        }
        Some(Kind::Op(op)) => matches!(op.as_str(), ")" | "]" | "}"),
        Some(Kind::Str { .. } | Kind::Number) => true,
        _ => false,
    }
}

fn uses_project(arg: &[Token]) -> bool {
    if arg.len() < 3 || name(&arg[0]) != "cwd" || name(&arg[1]) != "=" {
        return false;
    }
    arg[2..]
        .chunk_by(|a, b| string(a).is_some() && string(b).is_some())
        .any(|part| {
            literal(part)
                .unwrap_or_else(|| name(&part[0]).to_owned())
                .replace("godot_", "")
                .replace("_godot", "")
                .contains("godot")
        })
}

fn command_argument(arg: &[Token]) -> Option<String> {
    if arg.len() > 2 && name(&arg[1]) == "=" {
        if !matches!(name(&arg[0]), "args" | "cmd" | "command" | "executable") {
            return None;
        }
        literal(&arg[2..])
    } else {
        literal(arg)
    }
}

fn check_statement(
    tokens: &[Token],
    launcher: bool,
    docstring: Option<usize>,
    builders: &Builders,
    mut report: impl FnMut(usize, &str),
) {
    if bare_tuple(tokens) {
        report(tokens[0].line, "command tuple beginning with a bare godot");
    }
    let retired_imports = ["fcntl", "hashlib", "stat", "repo_files", "tools.repo_files"];
    let retired_calls = [
        "rmtree",
        "copytree",
        "copyfileobj",
        "walk",
        "chmod",
        "unlink",
        "symlink_to",
        "ioctl",
    ];
    imports(tokens, |module, item, _| {
        if BUILDERS.contains(&module) && (RESOLVERS.contains(&item) || item == "*") {
            report(tokens[0].line, "imports the Godot resolver");
        }
        if launcher && (retired_imports.contains(&module) || retired_imports.contains(&item)) {
            report(tokens[0].line, "retired project snapshot import");
        }
    });
    let mut flags: Vec<&Token> = Vec::new();
    for (i, t) in tokens.iter().enumerate() {
        let prev = i.checked_sub(1).map_or("", |p| name(&tokens[p]));
        let before = i.checked_sub(2).map_or("", |p| name(&tokens[p]));
        if prev == "."
            && RESOLVERS.contains(&name(t))
            && (before == "godot"
                || target(&tokens[..i - 1])
                    .is_some_and(|(_, owner)| builders.modules.contains(&owner)))
        {
            report(t.line, "calls the Godot resolver");
        }
        if launcher && ((prev == "." && retired_calls.contains(&name(t))) || name(t) == "FICLONE") {
            report(t.line, "retired project snapshot operation");
        }
        if name(t) == "[" && subscript(&tokens[..i]) {
            continue;
        }
        if !matches!(name(t), "(" | "[") {
            continue;
        }
        let args = arguments(&tokens[i + 1..]);
        let called = target(&tokens[..i])
            .map(|(_, called)| called)
            .unwrap_or_else(|| {
                if i > 0 && matches!(tokens[i - 1].kind, Kind::Name(_)) {
                    prev.to_owned()
                } else {
                    String::new()
                }
            });
        let method = called.rsplit('.').next().unwrap_or_default();
        let is_call = !method.is_empty() && !STATEMENT_KEYWORDS.contains(&method);
        let Some(first) = args.first() else { continue };
        let comma = tokens
            .get(i + 1 + first.len())
            .is_some_and(|t| name(t) == ",");
        if name(t) == "[" || (!is_call && comma) {
            if starts_command(first) {
                report(t.line, "command beginning with a bare godot");
            }
        } else if method == "which" && literal(first).as_deref() == Some("godot") {
            report(t.line, "looks up a bare godot");
        } else if method == "add_argument" && (before == "." || called.contains('.')) {
            for arg in args {
                if literal(arg).is_some() {
                    flags.extend(arg);
                }
            }
        } else if STARTERS.contains(&method) {
            if args.iter().any(|a| uses_project(a)) {
                report(t.line, "launches in a Godot project");
            }
            if args
                .iter()
                .filter_map(|a| command_argument(a))
                .any(|s| bare_engine(&s, false) || path_flag(&s))
            {
                report(t.line, "starts a command naming Godot");
            }
        }
    }

    // Python joins adjacent string literals, including across physical lines.
    let mut i = 0;
    while i < tokens.len() {
        let start = i;
        while tokens.get(i).and_then(string).is_some() {
            i += 1;
        }
        if start == i {
            i += 1;
            continue;
        }
        let t = &tokens[start];
        let Some(value) = literal(&tokens[start..i]) else {
            report(t.line, "cannot decode Python literal");
            continue;
        };
        if path_flag(&value)
            && docstring.is_none_or(|i| start < i)
            && !flags.iter().any(|f| std::ptr::eq(*f, t))
        {
            report(t.line, "names Godot's --path");
        }
        if value.contains("project.godot") || value == "PSIV_GODOT" {
            report(t.line, "names a Godot project or executable selector");
        }
    }
}

pub(super) fn problems(path: &str, text: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let lines = match tokens_with_docs(text) {
        Ok(lines) => lines.collect::<Vec<_>>(),
        Err(e) => return vec![format!("{path}:{e}")],
    };
    let builders = Builders::collect(lines.iter().map(|(line, _)| line.as_slice()));
    for (line, docstring) in lines {
        for (index, statement) in statements(&line).into_iter().enumerate() {
            check_statement(
                statement,
                path == "tools/godot.py",
                if index == 0 { docstring } else { None },
                &builders,
                |number, problem| {
                    problems.push(format!("{path}:{number}: {problem}"));
                },
            );
        }
    }
    problems
}
