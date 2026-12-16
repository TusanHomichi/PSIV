use super::*;

const README: &str = include_str!("../../../../README.md");
const DEVELOPMENT: &str = include_str!("../../../../docs/DEVELOPMENT.md");
const MODDING: &str = include_str!("../../../../docs/MODDING.md");
const RUN_SH: &str = include_str!("../../../../godot/run.sh");

fn python_prepares_ok(text: &str) -> bool {
    python_prepares(text).unwrap_or_else(|problem| panic!("{problem} in {text:?}"))
}

#[test]
fn every_census_escape_is_flagged() {
    let escapes = [
        (
            "tools/multi_line.py",
            "from godot import resolve\ncmd = [str(resolve()),\n    \"--path\",\n    str(ROOT / \"godot\")]\n",
        ),
        (
            "tools/project_dir.py",
            "from tools.godot import find\nPROJECT_DIR = ROOT / \"godot\"\nsubprocess.run([find(), \"--path\", str(PROJECT_DIR)])\n",
        ),
        (
            "tools/cwd.py",
            "import godot\nsubprocess.run([str(godot.resolve())], cwd=ROOT / \"godot\")\n",
        ),
        (
            "tools/cwd_bare.py",
            "subprocess.Popen([\"godot\", \"--headless\"], cwd=ROOT / \"godot\")\n",
        ),
        (
            "tools/positional.py",
            "subprocess.run([GODOT, str(ROOT / \"godot/project.godot\")])\n",
        ),
        ("tools/cd.sh", "cd godot && godot --headless\n"),
        (
            "tools/rev_parse.sh",
            "\"$(python3 tools/godot.py)\" \\\n  --path \"$(git rev-parse --show-toplevel)/godot\"\n",
        ),
        (
            "tools/positional.sh",
            "\"$PSIV_GODOT\" --headless \"$PWD/godot/project.godot\"\n",
        ),
        (
            "tools/certify_old.py",
            "command = [\"timeout\", \"9s\", str(godot), \"--path\", \"godot\"]\n",
        ),
        (
            "tools/tape_old.py",
            "from godot import find as find_godot\nGODOT = find_godot()\n",
        ),
        (
            "godot/run_old.sh",
            "psiv_godot=$(python3 tools/godot.py) || exit 1\nnohup \"$psiv_godot\" --path godot &\n",
        ),
        (
            "tools/deploy_old.sh",
            "GODOT=\"$(python3 \"$HERE/tools/godot.py\")\"\n\"$GODOT\" --headless --path \"$HERE/godot\"\n",
        ),
        (
            "tools/shell_string.py",
            "subprocess.run(\"godot --headless --path godot\", shell=True)\n",
        ),
        (
            "tools/os_system.py",
            "import os\nos.system(\"godot --headless --path godot\")\n",
        ),
        (
            "tools/which.py",
            "import shutil, subprocess\nsubprocess.run([shutil.which(\"godot\"), \"--headless\"])\n",
        ),
        (
            "tools/absolute.py",
            "subprocess.run([\"/usr/bin/godot\", \"--headless\"])\n",
        ),
    ];
    for (name, text) in escapes {
        let problems = launcher_problems(name, text);
        assert!(!problems.is_empty(), "{name} escaped the census: {text:?}");
    }
}

#[test]
fn builder_callers_and_other_path_flags_pass() {
    let passing = [
        (
            "oracle/x.py",
            "parser.add_argument(\"--path\", action=\"store_true\")\n",
        ),
        ("oracle/x.sh", "BIN=$(psiv-oracle --path)\n"),
        (
            "tools/j.py",
            "git(\"rev-parse\", \"--path-format=absolute\", \"--git-common-dir\")\n",
        ),
        (
            "tools/g.py",
            "from godot import godot_command, require\ncommand = godot_command(run_root, \"--headless\", prefix=(\"timeout\", \"9s\"))\n",
        ),
        (
            "tools/h.sh",
            "python3 tools/godot.py check || exit 1\nnohup python3 tools/godot.py run -- --headless &\n",
        ),
        (
            "tools/k.py",
            "GODOT = \"godot\"  # a lock class name\nLOCK_CLASSES = (GODOT,)\n",
        ),
        (
            "tools/git.py",
            "subprocess.run([\"git\", \"rev-parse\", \"--path-format=absolute\"])\n",
        ),
    ];
    for (name, text) in passing {
        let problems = launcher_problems(name, text);
        assert!(problems.is_empty(), "{name}: {problems:?}");
    }
}

#[test]
fn retired_snapshot_code_is_flagged_only_for_tools_godot_py() {
    let retired = [
        "import fcntl\n",
        "import hashlib\n",
        "import stat\n",
        "from tools import repo_files\n",
        "import tools.repo_files\n",
        "shutil.rmtree(root)\n",
        "shutil.copytree(a, b)\n",
        "shutil.copyfileobj(a, b)\n",
        "os.walk(root)\n",
        "os.chmod(path, 0o755)\n",
        "os.unlink(path)\n",
        "link.symlink_to(target)\n",
        "module.ioctl(fd, request)\n",
        "x = FICLONE\n",
    ];
    for snippet in retired {
        let problems = launcher_problems("tools/godot.py", snippet);
        assert!(!problems.is_empty(), "retired code passed: {snippet:?}");
        let other = launcher_problems("tools/other.py", snippet);
        assert!(other.is_empty(), "other.py: {other:?}");
    }
    assert!(launcher_problems("tools/godot.py", "from godot import godot_command\n").is_empty());
}

#[test]
fn project_builder_calls_and_aliases_prepare() {
    for source in [
        "from tools.godot import create_run_root\ncreate_run_root(receipt)\n",
        "from tools.godot import prepare as prepare_godot\nprepare_godot(root)",
        "from godot import create_run_root as snapshot\nsnapshot(root)",
        "from tools import godot as client\nclient.prepare(root)",
        "import tools.godot\ntools.godot.create_run_root(root)",
    ] {
        assert!(python_prepares_ok(source), "{source:?}");
    }
}

#[test]
fn other_helpers_comments_and_strings_do_not_prepare() {
    let mixed = concat!(
        "from tools import godot, oracle_host, native_verifier\n",
        "from tools.godot import create_run_root\n",
        "oracle_host.prepare()\nnative_verifier.prepare()\n",
        "# godot.prepare(root)\n",
        "\"create_run_root(root)\"\n",
    );
    assert!(!python_prepares_ok(mixed), "{mixed:?}");
    let source = "from tools.godot import create_run_root\ncreate_run_root(receipt)\n";
    let changed = source.replace("create_run_root(receipt)", "unprepared_copy(receipt)");
    let negative = format!("{changed}# create_run_root(receipt)\n");
    assert!(!python_prepares_ok(&negative), "{negative:?}");
}

#[test]
fn verifier_launchers_leave_preparation_to_the_native_verifier() {
    for (name, source) in [
        (
            "tools/certify.py",
            include_str!("../../../../tools/certify.py"),
        ),
        (
            "tools/verify_native_tape.py",
            include_str!("../../../../tools/verify_native_tape.py"),
        ),
        (
            "tools/verify_native_route.py",
            include_str!("../../../../tools/verify_native_route.py"),
        ),
        (
            "tools/verify_native_flash_attack.py",
            include_str!("../../../../tools/verify_native_flash_attack.py"),
        ),
        (
            "tools/verify_ending_staff.py",
            include_str!("../../../../tools/verify_ending_staff.py"),
        ),
        (
            "tools/verify_ending_credits.py",
            include_str!("../../../../tools/verify_ending_credits.py"),
        ),
        ("tools/godot.py", include_str!("../../../../tools/godot.py")),
    ] {
        assert!(!python_prepares_ok(source), "{name}");
    }
}

#[test]
fn malformed_python_is_an_error() {
    assert!(python_prepares("value = 'unterminated\n").is_err());
}

#[test]
fn shell_launcher_prepares_but_dead_forms_do_not() {
    assert!(shell_prepares(RUN_SH));
    let marker = "python3 tools/godot.py run -- \\";
    let at = RUN_SH.find(marker).expect("launcher run line");
    let start = RUN_SH[..at].rfind('\n').map_or(0, |index| index + 1);
    let end = RUN_SH[at..]
        .find('\n')
        .map_or(RUN_SH.len(), |index| at + index);
    for dead in [
        "# python3 tools/godot.py prepare",
        "echo \"python3 tools/godot.py prepare\"",
        "cat <<'EOF'\npython3 tools/godot.py prepare\nEOF",
    ] {
        let changed = format!("{}{dead}{}", &RUN_SH[..start], &RUN_SH[end..]);
        assert_ne!(changed, RUN_SH);
        assert!(!shell_prepares(&changed), "dead form prepared: {dead:?}");
    }
}

#[test]
fn shell_prepare_command_forms_and_quotes() {
    for ready in [
        "python3 tools/godot.py prepare\n",
        "python3 tools/godot.py run-root\n",
        "python3 tools/godot.py run -- --headless\n",
        "nohup python3 tools/godot.py run &\n",
        "python3 \"$HERE/tools/godot.py\" prepare\n",
    ] {
        assert!(shell_prepares(ready), "{ready:?}");
    }
}

#[test]
fn quick_starts_prepare_and_removed_line_with_prose_does_not() {
    for (name, text) in [
        ("README.md", README),
        ("docs/DEVELOPMENT.md", DEVELOPMENT),
        ("docs/MODDING.md", MODDING),
    ] {
        assert!(markdown_prepares(text), "{name}");
        let removed = text.replace("python3 tools/godot.py prepare\n", "");
        assert_ne!(removed, text, "{name} has no prepare line");
        let with_prose = format!("{removed}\nRun `python3 tools/godot.py prepare` first.\n");
        assert!(!markdown_prepares(&with_prose), "{name}");
    }
}

#[test]
fn host_godot_paths_are_caught_and_controls_pass() {
    let version = "4.7.1";
    for line in [
        "GODOT = os.environ.get(\"PSIV_GODOT\", str(Path.home() / \".local/bin/psiv-godot-4.7.1\"))",
        "GODOT=\"$HOME/.local/bin/godot\"",
        "/opt/Godot_v4.7.1-stable_linux.x86_64",
        "Godot_v4.7.1-stable_mono_linux_x86_64",
        "/srv/engines/godot-4.7.1/bin",
    ] {
        assert!(host_godot(line, version), "{line:?}");
    }
    for line in [
        "PATH=\"$HOME/.local/bin:$PATH\" cargo zigbuild",
        "res://psiv.gdextension",
        "python3 tools/godot.py",
        "/srv/engines/godot-4.7.2/bin",
    ] {
        assert!(!host_godot(line, version), "{line:?}");
    }
}

#[test]
fn tuple_commands_and_parenthesized_arguments_are_visible() {
    for source in [
        "return (\"godot\", \"--headless\")",
        "cmd = \"godot\", \"--headless\"",
        "cmd = (\"godot\",)",
        "subprocess.run((\"godot --headless\"), shell=True)",
        "shutil.which((\"godot\"))",
        "cmd = ['god' 'ot', '--editor']",
        "args = ['--pa' 'th']",
        "cmd = ('go\\x64ot', '--headless')",
    ] {
        assert!(
            !launcher_problems("tools/probe.py", source).is_empty(),
            "{source}"
        );
    }
    for source in [
        "pair('godot', 'label')",
        "cmd = ('godot')",
        "return foo('godot', 'label')",
    ] {
        assert!(
            launcher_problems("tools/probe.py", source).is_empty(),
            "{source}"
        );
    }
}

#[test]
fn relative_imports_identify_the_resolver_and_project_builder() {
    assert!(!launcher_problems("tools/probe.py", "from .godot import resolve").is_empty());
    assert!(python_prepares_ok(
        "from ..tools.godot import prepare as p\np(root)"
    ));
    assert!(python_prepares_ok(
        "from .godot import create_run_root\ncreate_run_root()"
    ));
}

#[test]
fn only_actual_docstrings_and_argument_names_exempt_path_flags() {
    let source = "\"\"\"--path in module help\"\"\"\ndef tool():\n    \"--path in function help\"\n    parser.add_argument('--path')\n";
    assert!(launcher_problems("tools/probe.py", source).is_empty());
    for tail in ["'--path'", "command('--path')", "print('--path')"] {
        let changed = format!("{source}{tail}\n");
        assert!(
            !launcher_problems("tools/probe.py", &changed).is_empty(),
            "{tail}"
        );
    }
}

#[test]
fn here_strings_and_shifts_do_not_hide_commands_or_create_them() {
    for prefix in ["tag=$(cat <<< \"$x\")", "value=$((1 << 2))"] {
        assert!(shell_prepares(&format!(
            "{prefix}\npython3 tools/godot.py run --headless\n"
        )));
    }
    assert!(!shell_prepares("python3 tools/godot.py run#disabled"));
    assert!(!markdown_prepares(
        "~~~text\npython3 tools/godot.py prepare\n~~~"
    ));
}

#[test]
fn inline_docstrings_only_exempt_the_docstring() {
    for source in [
        "def tool(path=\"--path\"): \"\"\"help\"\"\"\n",
        "class Tool(\"--path\"): \"\"\"help\"\"\"\n",
    ] {
        assert!(
            !launcher_problems("tools/probe.py", source).is_empty(),
            "{source:?}"
        );
    }
    for source in [
        "def tool(): \"\"\"--path help\"\"\"\n",
        "class Tool: \"\"\"--path help\"\"\"\n",
    ] {
        assert!(
            launcher_problems("tools/probe.py", source).is_empty(),
            "{source:?}"
        );
    }
}

#[test]
fn adjacent_string_literals_in_cwd_still_name_godot() {
    for source in [
        "subprocess.run(cmd, cwd=\"go\" \"dot\")\n",
        "subprocess.run(cmd, cwd=ROOT / \"go\" \"dot\")\n",
        "subprocess.run(cmd, cwd=(\"go\"\n    \"dot\"))\n",
    ] {
        let problems = launcher_problems("tools/probe.py", source);
        assert!(
            problems
                .iter()
                .any(|problem| problem.ends_with("launches in a Godot project")),
            "{source:?}: {problems:?}"
        );
    }
}

#[test]
fn keyword_starters_and_keyword_starter_arguments_are_visible() {
    for source in [
        "if ok:\n    pass\nelif (\"godot\", \"--headless\"):\n    pass\n",
        "while (\"godot\", \"--headless\"):\n    break\n",
        "with ((\"godot\", \"--headless\"),):\n    pass\n",
        "raise (\"godot\", \"--headless\")\n",
        "starter = lambda: (\"godot\", \"--headless\")\n",
        "match key:\n    case _ if (\"godot\", \"--headless\"):\n        pass\n",
        "subprocess.run(args=\"godot --headless\")\n",
        "os.system(command=\"godot --headless\")\n",
    ] {
        assert!(
            !launcher_problems("tools/probe.py", source).is_empty(),
            "{source:?}"
        );
    }
}

#[test]
fn resolver_star_and_module_alias_imports_are_flagged() {
    for source in [
        "from godot import resolve as project\n",
        "from godot import *\n",
        "from tools.godot import *\n",
        "from .godot import *\n",
        "import godot as engine\nengine.resolve()\n",
        "import tools.godot as engine\nengine.find()\n",
        "from tools import godot as engine\nengine.check()\n",
        "import godot as engine\nengine.ENV\n",
    ] {
        assert!(
            !launcher_problems("tools/probe.py", source).is_empty(),
            "{source:?}"
        );
    }
}

#[test]
fn parenthesized_project_builder_calls_prepare() {
    for source in [
        "import godot\n(godot.prepare)(root)\n",
        "from tools import godot as aliased\n(aliased.create_run_root)(root)\n",
        "import tools.godot as aliased\n(aliased.create_run_root)(root)\n",
    ] {
        assert!(python_prepares_ok(source), "{source:?}");
    }
    assert!(!python_prepares_ok(
        "from tools import oracle_host as aliased\n(aliased.prepare)(root)\n"
    ));
}

#[test]
fn heredoc_delimiters_honor_indentation_and_quoted_tags() {
    for dead in [
        "cat <<'EOF'\n\tEOF\npython3 tools/godot.py prepare\nEOF\n",
        "cat <<'EOF'\n  EOF\npython3 tools/godot.py prepare\nEOF\n",
        "cat <<-'EOF'\n  EOF\npython3 tools/godot.py prepare\nEOF\n",
        "cat <<'END-X'\npython3 tools/godot.py prepare\nEND-X\n",
        "cat <<\"END-X\"\npython3 tools/godot.py prepare\nEND-X\n",
        "cat <<-'END-X'\npython3 tools/godot.py prepare\n  END-X\nEND-X\n",
    ] {
        assert!(!shell_prepares(dead), "{dead:?}");
    }
    assert!(shell_prepares(
        "cat <<-'EOF'\n\tEOF\npython3 tools/godot.py prepare\n"
    ));
}

#[test]
fn oracle_path_flag_does_not_excuse_another_command() {
    for source in [
        "psiv-oracle --path; \"$engine\" --path \"$project\"\n",
        "psiv-oracle --path && \"$engine\" --headless --path \"$project\"\n",
        "psiv-oracle --path || \"$engine\" --path \"$project\"\n",
        "out=$(psiv-oracle --path); \"$engine\" --path \"$project\"\n",
    ] {
        let problems = launcher_problems("tools/probe.sh", source);
        assert!(
            problems
                .iter()
                .any(|problem| problem.ends_with("launcher names Godot's --path")),
            "{source:?}: {problems:?}"
        );
    }
    assert!(launcher_problems("tools/probe.sh", "psiv-oracle --path \"$project\"\n").is_empty());
}

#[test]
fn formatted_fields_contain_real_code_but_literal_braces_do_not() {
    for source in [
        r#"f"{subprocess.run(['godot', '--headless'])}""#,
        r#"f"message {shutil.which('godot')!s}""#,
        r#"f"message {value:{godot.resolve()}}""#,
        r#"f"""{f'{subprocess.run(["godot"])}'}""""#,
    ] {
        assert!(
            !launcher_problems("tools/probe.py", source).is_empty(),
            "{source:?}"
        );
    }
    for source in [
        "from godot import prepare\nf'{prepare(root)}'",
        "from godot import prepare\nf'{value:{prepare(root)}}'",
        "import godot\nf'{godot.create_run_root(root)!r}'",
    ] {
        assert!(python_prepares_ok(source), "{source:?}");
    }
    for source in [r#"f"{project.godot}""#, r#"f"value {project.godot!r}""#] {
        assert!(
            launcher_problems("tools/probe.py", source).is_empty(),
            "{source:?}"
        );
    }
    let ordinary = launcher_problems("tools/probe.py", "run('--path')");
    assert!(!ordinary.is_empty());
    assert_eq!(
        launcher_problems("tools/probe.py", r#"f"{run('--path')}""#),
        ordinary
    );
    for source in [r#"f"{lookup('--path')}""#, r#"f"{root}/project.godot""#] {
        assert_eq!(
            launcher_problems("tools/probe.py", source).len(),
            1,
            "{source:?}"
        );
    }
    let text = r#"f"{{subprocess.run(['godot', '--headless'])}}""#;
    assert!(launcher_problems("tools/probe.py", text).is_empty());
    assert!(!python_prepares_ok(
        "from godot import prepare\nf'{{prepare(root)}}'"
    ));
}

#[test]
fn unmatched_closing_brackets_do_not_underflow_bare_tuples() {
    for source in ["x = )\n", "return )\n", "foo) = 'bar', 'baz'\n"] {
        assert!(
            launcher_problems("tools/probe.py", source).is_empty(),
            "{source:?}"
        );
    }
    assert!(!launcher_problems("tools/probe.py", "cmd = 'godot', '--headless'\n").is_empty());
}

#[test]
fn subscripts_are_not_confused_with_godot_command_lists() {
    for source in [
        r#"mapping["godot"]"#,
        r#"mapping["godot", "--headless"]"#,
        r#"obj.attr["godot"]"#,
        r#"obj.run["godot"]"#,
        r#"lookup()["godot"]"#,
        r#"items[0]["godot"]"#,
        r#"{"a": 1}["godot"]"#,
    ] {
        let problems = launcher_problems("tools/probe.py", source);
        assert!(problems.is_empty(), "{source:?}: {problems:?}");
    }
    for source in [
        r#"cmd = ["godot", "--headless"]"#,
        r#"subprocess.run(["godot", "--headless"])"#,
        r#"return ["godot"]"#,
        r#"commands = [["godot", "--headless"]]"#,
    ] {
        assert!(
            !launcher_problems("tools/probe.py", source).is_empty(),
            "{source:?}"
        );
    }
}

#[test]
fn statement_keywords_check_parenthesized_tuples_as_tuples() {
    for source in [
        "except (\"godot\", \"--headless\"):\n    pass\n",
        "match x:\n    case (\"godot\", \"--headless\"):\n        pass\n",
        "match (\"godot\", \"--headless\"):\n    pass\n",
        "del (\"godot\", \"--headless\")\n",
        "assert (\"godot\", \"--headless\")\n",
        "raise (\"godot\", \"--headless\")\n",
    ] {
        let problems = launcher_problems("tools/probe.py", source);
        assert!(
            problems
                .iter()
                .any(|problem| problem.ends_with("command beginning with a bare godot")),
            "{source:?}: {problems:?}"
        );
    }
}

#[test]
fn format_spec_literals_are_checked() {
    for (source, expected) in [
        (r#"f"{x:--path}""#, "names Godot's --path"),
        (r#"f"{x:--path{width}}""#, "names Godot's --path"),
        (
            r#"f"{x:project.godot}""#,
            "names a Godot project or executable selector",
        ),
        (
            r#"f"{x:PSIV_GODOT}""#,
            "names a Godot project or executable selector",
        ),
    ] {
        let problems = launcher_problems("tools/probe.py", source);
        assert!(
            problems.iter().any(|problem| problem.ends_with(expected)),
            "{source:?}: {problems:?}"
        );
    }
    assert!(launcher_problems("tools/probe.py", r#"f"{x:>10}""#).is_empty());
}

#[test]
fn nohup_accepts_spaces_and_tabs() {
    for ready in [
        "nohup python3 tools/godot.py run &\n",
        "nohup\tpython3 tools/godot.py run &\n",
        "nohup \t  python3 tools/godot.py prepare\n",
    ] {
        assert!(shell_prepares(ready), "{ready:?}");
    }
    assert!(!shell_prepares(
        "nohup_not_a_command python3 tools/godot.py run\n"
    ));
}

#[test]
fn heredocs_ignore_quoted_operators_and_strip_separator_tags() {
    for ready in [
        "echo \"x << y\"\npython3 tools/godot.py prepare\n",
        "echo 'x << y'\npython3 tools/godot.py run\n",
        "echo \"x \\\"<< y\\\"\"\npython3 tools/godot.py prepare\n",
    ] {
        assert!(shell_prepares(ready), "{ready:?}");
    }
    for dead in [
        "cat <<EOF;\npython3 tools/godot.py prepare\nEOF\n",
        "cat <<-EOF;\npython3 tools/godot.py prepare\nEOF\n",
        "cat <<'EOF';\npython3 tools/godot.py prepare\nEOF\n",
        "cat <<EOF &&\npython3 tools/godot.py prepare\nEOF\n",
    ] {
        assert!(!shell_prepares(dead), "{dead:?}");
    }
    for ready in [
        "cat <<EOF;\npython3 tools/godot.py prepare\nEOF\npython3 tools/godot.py run\n",
        "cat <<'EOF';\npython3 tools/godot.py prepare\nEOF\npython3 tools/godot.py prepare\n",
    ] {
        assert!(shell_prepares(ready), "{ready:?}");
    }
}

#[test]
fn launch_fixture_reports_contract_perturbations() {
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fixture = psiv_testkit::scratch_dir("godot-launch-check");
    let mut required: Vec<&str> = vec!["godot/run.sh", ".godot-version"];
    required.extend_from_slice(QUICK_STARTS);
    required.extend_from_slice(CLIENTS);
    for &(path, _) in BUILDERS {
        if !required.contains(&path) {
            required.push(path);
        }
    }
    for &name in &required {
        let target = fixture.join(name);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::copy(repo.join(name), &target)
            .unwrap_or_else(|error| panic!("copy {name}: {error}"));
    }
    let files: Vec<String> = required.iter().map(|name| (*name).to_owned()).collect();
    let baseline = check(&fixture, &files);
    assert!(baseline.is_empty(), "{baseline:?}");

    let read = |name: &str| std::fs::read_to_string(fixture.join(name)).unwrap();
    let append = |text: &str, line: &str| {
        let number = text.lines().count() + 1;
        let mut changed = text.to_owned();
        if !changed.ends_with('\n') {
            changed.push('\n');
        }
        changed.push_str(line);
        changed.push('\n');
        (changed, number)
    };
    let mut cases: Vec<(&str, String, String)> = Vec::new();

    let run_sh = read("godot/run.sh");
    let marker = "python3 tools/godot.py run -- \\";
    let at = run_sh.find(marker).expect("run.sh launch line");
    let start = run_sh[..at].rfind('\n').map_or(0, |index| index + 1);
    let end = run_sh[at..]
        .find('\n')
        .map_or(run_sh.len(), |index| at + index);
    cases.push((
        "godot/run.sh",
        format!("{}# launch removed{}", &run_sh[..start], &run_sh[end..]),
        "godot/run.sh:1: launch the prepared project through tools/godot.py run".to_owned(),
    ));

    let builder = "rust/psiv-native-verify/src/certification/orchestrate.rs";
    let original = read(builder);
    let changed = original.replace("create_run_root(", "create_run_root_removed(");
    assert_ne!(changed, original);
    cases.push((
        builder,
        changed,
        format!("{builder}:1: missing shared builder call create_run_root("),
    ));

    let client = "tools/verify_native_route.py";
    let (changed, _) = append(
        &read(client),
        "from tools.godot import prepare\nprepare(root)",
    );
    cases.push((
        client,
        changed,
        format!("{client}:1: leave project preparation to the native verifier"),
    ));

    let extension_file = "tools/verify_native_flash_attack.py";
    let (changed, _) = append(&read(extension_file), "# extension_list");
    cases.push((
        extension_file,
        changed,
        format!("{extension_file}:1: the native verifier owns the extension index"),
    ));

    let host_file = "tools/verify_native_tape.py";
    let version = read(".godot-version").trim().to_owned();
    let line = format!("GODOT = \"/opt/godot-{version}/bin\"");
    let (changed, number) = append(&read(host_file), &line);
    cases.push((
        host_file,
        changed,
        format!("{host_file}:{number}: host Godot path or pinned version in source"),
    ));

    for (name, changed, expected) in cases {
        let original = std::fs::read_to_string(fixture.join(name)).unwrap();
        std::fs::write(fixture.join(name), changed.as_bytes()).unwrap();
        let problems = check(&fixture, &files);
        std::fs::write(fixture.join(name), original).unwrap();
        assert_eq!(problems, vec![expected], "{name}");
    }
}
