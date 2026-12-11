//! Linux syscall audit of the real CLI, including threads and failed probes.
//! Runtime allowances come from a separate std-only probe, never from the
//! builder being checked. No repository path is an allowed runtime input.
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output};

pub fn checked(command: &mut Command) -> Output {
    let output = command.output().expect("start audit prerequisite");
    assert!(
        output.status.success(),
        "{command:?}:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// A gate worktree can link build/ to shared storage, and descriptor
/// annotations name physical paths even if the caller used a linked parent, so
/// every root is resolved once, before any ROM, executable, or output
/// allowance derives from it: a shared root (the release target) here,
/// created if missing, and a run's own directory by
/// `psiv_testkit::EvidenceDir::create`. This never resolves or broadens a
/// dependency supplied by the builder.
pub fn create_run_root(path: &Path) -> PathBuf {
    std::fs::create_dir_all(path).unwrap();
    path.canonicalize().unwrap()
}

/// The candidate tree: every file Git tracks or would track (unignored
/// untracked files included), relative to `repo`. Ignored local inputs, the
/// ROM among them, are never listed.
fn repo_files(repo: &Path) -> Vec<PathBuf> {
    let files = checked(Command::new("git").current_dir(repo).args([
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ]));
    files
        .stdout
        .split(|&b| b == 0)
        .filter(|n| !n.is_empty())
        .map(|name| PathBuf::from(std::str::from_utf8(name).expect("UTF-8 repository path")))
        .collect()
}

/// A fresh copy of the candidate tree for one run to trace in.
pub fn copy_tree(repo: &Path, tree: &Path) {
    for name in repo_files(repo) {
        let source = repo.join(&name);
        let target = tree.join(&name);
        let Ok(meta) = source.symlink_metadata() else {
            continue;
        };
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        if meta.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(source).unwrap(), target).unwrap();
        } else if meta.is_file() {
            std::fs::copy(source, target).unwrap();
        }
    }
}

/// The build tree every run reuses: the same files as [`copy_tree`], mirrored
/// by content, so Cargo rebuilds only the crates whose files differ from the
/// last build in it (`psiv_testkit::mirror_files`).
pub fn sync_tree(repo: &Path, tree: &Path) {
    psiv_testkit::mirror_files(repo, &repo_files(repo), tree);
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => (),
            part => out.push(part),
        }
    }
    out
}

// strace C strings (including non-ASCII, quotes, backslashes and octal).
fn quoted(text: &str) -> (String, usize) {
    assert!(text.starts_with('"'), "missing quoted path: {text}");
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 1;
    while i < bytes.len() {
        let b = bytes[i];
        i += 1;
        match b {
            b'"' => return (String::from_utf8(out).expect("UTF-8 input path"), i),
            b'\\' => {
                let b = bytes[i];
                i += 1;
                out.push(match b {
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    b'\\' => b'\\',
                    b'"' => b'"',
                    b'0'..=b'7' => {
                        let mut value = b - b'0';
                        for _ in 0..2 {
                            if let Some(b'0'..=b'7') = bytes.get(i) {
                                value = value * 8 + bytes[i] - b'0';
                                i += 1;
                            } else {
                                break;
                            }
                        }
                        value
                    }
                    _ => panic!("unsupported strace escape: {text}"),
                });
            }
            b => out.push(b),
        }
    }
    panic!("unterminated strace string: {text}")
}

fn annotation(text: &str) -> Option<&str> {
    let (_, tail) = text.split_once('<')?;
    let (path, _) = tail.split_once('>')?;
    path.starts_with('/').then_some(path)
}

fn own_proc(path: PathBuf, pid: &str) -> PathBuf {
    if let Ok(tail) = path.strip_prefix(format!("/proc/{pid}")) {
        Path::new("/proc/self").join(tail)
    } else {
        path
    }
}

// Output links are dependencies at creation, even if an eventual read fails
// or the link is deleted before parsing. A self-contained pack cannot depend
// on an external link target. Parent traversal is rejected separately rather
// than incorrectly cancelling `..` before following a symlink.
fn output_links(root: &Path, reads: &mut BTreeSet<PathBuf>) {
    let meta = match root.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => panic!("cannot inspect initial output {}: {e}", root.display()),
    };
    if meta.is_symlink() {
        reads.insert(
            root.parent()
                .unwrap()
                .join(std::fs::read_link(root).unwrap()),
        );
    } else if meta.is_dir() {
        for entry in std::fs::read_dir(root).unwrap() {
            output_links(&entry.unwrap().path(), reads);
        }
    }
}

fn at_path<'a>(args: &'a str, cwd: &Path) -> (PathBuf, &'a str) {
    let (fd, rest) = args.split_once(", ").expect("dirfd and path");
    let base = annotation(fd).map(PathBuf::from).unwrap_or_else(|| {
        assert_eq!(fd, "AT_FDCWD", "unresolved dirfd: {args}");
        cwd.to_owned()
    });
    let (name, used) = quoted(rest);
    (base.join(name), &rest[used..])
}

/// Read/probe paths and link dependencies from one syscall. Record both
/// spellings and the kernel's resolved descriptor; never use a later
/// canonicalization as the sole protection for output symlinks.
fn paths(line: &str, cwd: &Path, pid: &str) -> Vec<PathBuf> {
    if line.starts_with("+++") || line.starts_with("---") {
        return vec![];
    }
    let (call, args) = line.split_once('(').expect("complete strace syscall");
    assert!(
        !matches!(call, "chdir" | "fchdir"),
        "builder changed cwd: {line}"
    );
    if matches!(call, "symlink" | "symlinkat") {
        let (target, used) = quoted(args);
        let rest = args[used..].strip_prefix(", ").unwrap();
        let link = if call == "symlinkat" {
            at_path(rest, cwd).0
        } else {
            cwd.join(quoted(rest).0)
        };
        return vec![link.parent().unwrap().join(target)];
    }
    if matches!(
        call,
        "rename" | "renameat" | "renameat2" | "link" | "linkat"
    ) {
        // Moving or hard-linking a foreign entry into output is also an
        // undeclared dependency, even if the source later disappears.
        let (source, rest) = if matches!(call, "rename" | "link") {
            let (name, used) = quoted(args);
            (cwd.join(name), &args[used..])
        } else {
            at_path(args, cwd)
        };
        let rest = rest.strip_prefix(", ").unwrap();
        let target = if matches!(call, "rename" | "link") {
            cwd.join(quoted(rest).0)
        } else {
            at_path(rest, cwd).0
        };
        return vec![source, target];
    }
    let (base, rest) = if matches!(
        call,
        "openat"
            | "openat2"
            | "newfstatat"
            | "statx"
            | "readlinkat"
            | "faccessat"
            | "faccessat2"
            | "execveat"
            | "unlinkat"
    ) {
        let (fd, rest) = args.split_once(", ").expect("dirfd and path");
        let base = annotation(fd).map(PathBuf::from).unwrap_or_else(|| {
            assert_eq!(fd, "AT_FDCWD", "unresolved dirfd: {line}");
            cwd.to_owned()
        });
        (base, rest)
    } else {
        (cwd.to_owned(), args)
    };
    let (name, consumed) = quoted(rest);
    let flags = rest[consumed..]
        .rsplit_once(" = ")
        .expect("syscall result")
        .0;
    // Read the flags after the path; a filename containing O_WRONLY is still
    // an input. Exclusive creation cannot open an existing input.
    if call.starts_with("open")
        && (flags.contains("O_WRONLY") || (flags.contains("O_CREAT") && flags.contains("O_EXCL")))
    {
        return vec![];
    }
    let raw = base.join(name);
    let requested = normalize(&raw);
    let mut found = vec![own_proc(raw.clone(), pid)];
    if requested != raw {
        found.push(own_proc(requested, pid));
    }
    if let Some(path) = line
        .rsplit_once(" = ")
        .and_then(|(_, result)| annotation(result))
    {
        found.push(own_proc(PathBuf::from(path), pid));
    } else if !raw.starts_with("/proc")
        && let Ok(path) = raw.canonicalize()
    {
        found.push(own_proc(path, pid));
    }
    found
}

pub struct Trace {
    pub process: Output,
    pub reads: BTreeSet<PathBuf>,
    links: BTreeSet<PathBuf>,
}

impl Trace {
    pub fn offenders(
        &self,
        runtime: &BTreeSet<PathBuf>,
        rom: &Path,
        output: &Path,
        binary: &Path,
    ) -> BTreeSet<PathBuf> {
        let mut bad = offenders(&self.reads, runtime, rom, output, binary);
        // Runtime/ROM permissions apply to reads, never to output links.
        // Otherwise a link to an allowed runtime directory could hide a
        // missing descendant probe outside that exact runtime allowance.
        bad.extend(
            self.links
                .iter()
                .filter(|p| {
                    !p.starts_with(output) || p.components().any(|c| c == Component::ParentDir)
                })
                .cloned(),
        );
        bad
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TraceSource {
    Builder,
    IndependentRuntime,
}

/// The independent probe only contributes known paths to the runtime allowlist.
/// strace 7.3 can close a dying probe thread with `???( <detached ...>`
/// (strace.c's droptcb, syscall.c's syscall_entering_decode). Leaving this
/// terminal record out can only narrow that allowlist. Never discard it from
/// a builder trace, where it could conceal an undeclared input. Named partial
/// calls and nonterminal unknown records still fail in both modes.
fn parse_trace(
    text: &str,
    cwd: &Path,
    pid: &str,
    source: TraceSource,
    succeeded: bool,
) -> (BTreeSet<PathBuf>, BTreeSet<PathBuf>) {
    let mut reads = BTreeSet::new();
    let mut links = BTreeSet::new();
    let lines: Vec<_> = text.lines().collect();
    for (index, line) in lines.iter().enumerate() {
        if source == TraceSource::IndependentRuntime
            && succeeded
            && index + 1 == lines.len()
            && *line == "???( <detached ...>"
        {
            continue;
        }
        if matches!(
            line.split_once('(').map(|(call, _)| call),
            Some("symlink" | "symlinkat" | "rename" | "renameat" | "renameat2" | "link" | "linkat")
        ) {
            links.extend(paths(line, cwd, pid));
        } else {
            reads.extend(paths(line, cwd, pid));
        }
    }
    (reads, links)
}

pub fn trace(
    binary: &Path,
    args: &[&Path],
    cwd: &Path,
    log: &Path,
    output: Option<&Path>,
) -> Trace {
    trace_from(binary, args, cwd, log, output, TraceSource::Builder)
}

/// This entry point is only for the separately compiled std-only probe.
/// Builder reads must always go through the strict `trace` entry point.
pub fn trace_runtime_probe(binary: &Path, cwd: &Path, log: &Path) -> Trace {
    trace_from(binary, &[], cwd, log, None, TraceSource::IndependentRuntime)
}

fn trace_from(
    binary: &Path,
    args: &[&Path],
    cwd: &Path,
    log: &Path,
    output: Option<&Path>,
    source: TraceSource,
) -> Trace {
    let mut reads = BTreeSet::new();
    let mut links = BTreeSet::new();
    if let Some(output) = output {
        output_links(output, &mut links);
    }
    let process = Command::new("strace").current_dir(cwd)
        .env_remove("LD_PRELOAD").env_remove("LD_LIBRARY_PATH")
        .args(["-ff", "-qq", "-yy", "-s", "0", "-e",
            "trace=open,openat,openat2,access,faccessat,faccessat2,stat,lstat,newfstatat,statx,readlink,readlinkat,chdir,fchdir,execve,execveat,symlink,symlinkat,rename,renameat,renameat2,link,linkat,unlink,unlinkat,rmdir", "-o"])
        .arg(log).arg(binary).args(args).output().expect("strace is required on Linux");
    let prefix = format!("{}.", log.file_name().unwrap().to_str().unwrap());
    let entries: Vec<_> = std::fs::read_dir(log.parent().unwrap())
        .unwrap()
        .map(Result::unwrap)
        .filter(|e| e.file_name().to_str().unwrap().starts_with(&prefix))
        .collect();
    let main_pid = entries
        .iter()
        .find(|e| {
            std::fs::read_to_string(e.path())
                .unwrap()
                .starts_with("execve(")
        })
        .expect("trace did not record execution")
        .file_name()
        .into_string()
        .unwrap();
    let main_pid = main_pid.strip_prefix(&prefix).unwrap();
    for entry in entries {
        let text = std::fs::read_to_string(entry.path()).unwrap();
        let (observed_reads, observed_links) =
            parse_trace(&text, cwd, main_pid, source, process.status.success());
        reads.extend(observed_reads);
        links.extend(observed_links);
    }
    assert!(
        !reads.is_empty(),
        "strace recorded no paths: {}",
        String::from_utf8_lossy(&process.stderr)
    );
    Trace {
        process,
        reads,
        links,
    }
}

pub fn offenders(
    reads: &BTreeSet<PathBuf>,
    runtime: &BTreeSet<PathBuf>,
    rom: &Path,
    output: &Path,
    binary: &Path,
) -> BTreeSet<PathBuf> {
    reads
        .iter()
        .filter(|p| {
            *p != rom
                && *p != binary
                && !runtime.contains(*p)
                && (!p.starts_with(output) || p.components().any(|c| c == Component::ParentDir))
        })
        .cloned()
        .collect()
}

#[test]
fn trace_paths_resolve_dirfds_missing_probes_and_escaped_names() {
    let cwd = Path::new("/tree");
    assert_eq!(
        paths(
            r#"openat(4</out/stage>, "a\040b", O_RDONLY) = 5</outside/table>"#,
            cwd,
            "12"
        ),
        [
            PathBuf::from("/out/stage/a b"),
            PathBuf::from("/outside/table")
        ]
    );
    assert_eq!(
        paths(
            r#"statx(AT_FDCWD</tree>, "hidden/../missing", 0, 0, 0) = -1 ENOENT"#,
            cwd,
            "12"
        ),
        [
            PathBuf::from("/tree/hidden/../missing"),
            PathBuf::from("/tree/missing")
        ]
    );
    assert_eq!(
        paths(
            r#"statx(3</proc/12/maps>, "", AT_EMPTY_PATH, 0, 0) = 0"#,
            cwd,
            "12"
        ),
        [PathBuf::from("/proc/self/maps")]
    );
    assert!(
        paths(
            r#"openat(AT_FDCWD</tree>, "out", O_WRONLY|O_CREAT) = 3</tree/out>"#,
            cwd,
            "12"
        )
        .is_empty()
    );
    let reads = [
        "/rom",
        "/out/pack",
        "/out-sibling/hidden",
        "/tree/docs/README.md",
        "/bin/pack",
    ]
    .map(PathBuf::from)
    .into();
    assert_eq!(
        offenders(
            &reads,
            &BTreeSet::new(),
            Path::new("/rom"),
            Path::new("/out"),
            Path::new("/bin/pack")
        ),
        [
            PathBuf::from("/out-sibling/hidden"),
            PathBuf::from("/tree/docs/README.md")
        ]
        .into()
    );
}

pub fn retail_bytes(path: &Path) -> Option<Vec<u8>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("local retail ROM absent: Rust pack input audit skipped");
            return None;
        }
        Err(e) => panic!("local ROM is unusable for the input audit: {e}"),
    };
    psiv_pack::Rom::verify(path, bytes.clone()).unwrap();
    Some(bytes)
}

#[test]
fn input_audit_skips_only_absent_roms_and_keeps_flag_names_in_paths() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../build/input-rom-kind-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    assert!(retail_bytes(&root.join("missing")).is_none());
    let wrong = root.join("wrong");
    std::fs::write(&wrong, [0; 16]).unwrap();
    assert!(std::panic::catch_unwind(|| retail_bytes(&wrong)).is_err());
    assert!(std::panic::catch_unwind(|| retail_bytes(&root)).is_err());
    let reads = paths(
        r#"openat(AT_FDCWD</tree>, "O_WRONLY-table", O_RDONLY) = 3</tree/O_WRONLY-table>"#,
        Path::new("/tree"),
        "12",
    );
    assert!(reads.contains(&PathBuf::from("/tree/O_WRONLY-table")));
    assert_eq!(
        paths(
            r#"access("/missing", R_OK)  = -1 ENOENT (No such file or directory)"#,
            Path::new("/tree"),
            "12"
        ),
        [PathBuf::from("/missing")]
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn link_dependencies_survive_removal_and_parent_traversal_is_not_excused() {
    let cwd = Path::new("/tree");
    // Capture the target from creation, without consulting a link that may
    // already have disappeared. Failed creation is also an attempted dependency.
    for line in [
        r#"symlink("/external/missing", "/out/alias") = 0"#,
        r#"symlinkat("/external/missing", 4</out/stage>, "alias") = 0"#,
    ] {
        assert_eq!(paths(line, cwd, "12"), [PathBuf::from("/external/missing")]);
    }
    assert_eq!(
        paths(
            r#"renameat2(4</out>, "stage", 4</out>, "renamed", 0) = 0"#,
            cwd,
            "12"
        ),
        [PathBuf::from("/out/stage"), PathBuf::from("/out/renamed")]
    );
    let parent = PathBuf::from("/out/branch/../outside");
    assert_eq!(
        offenders(
            &[parent.clone()].into(),
            &BTreeSet::new(),
            Path::new("/rom"),
            Path::new("/out"),
            Path::new("/bin/pack")
        ),
        [parent].into()
    );
}

#[test]
fn linked_build_parent_keeps_rom_binary_and_output_allowances_exact() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../build/input-root-identity-{}",
        std::process::id()
    ));
    let root = create_run_root(&root);
    let physical = root.join("physical");
    std::fs::create_dir(&physical).unwrap();
    let alias = root.join("linked-build");
    std::os::unix::fs::symlink(&physical, &alias).unwrap();
    let run = create_run_root(&alias.join("run"));
    assert_eq!(run, physical.join("run"));
    let rom = run.join("rom");
    let binary = run.join("builder");
    let output = run.join("output");
    let reads = [rom.clone(), binary.clone(), output.join("file")].into();
    assert!(offenders(&reads, &BTreeSet::new(), &rom, &output, &binary).is_empty());
    // Negative control: lexical allowances reject the very same physical
    // paths, as the full gate did when build/ was a symlink.
    let lexical = alias.join("run");
    assert_eq!(
        offenders(
            &reads,
            &BTreeSet::new(),
            &lexical.join("rom"),
            &lexical.join("output"),
            &lexical.join("builder")
        ),
        reads
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_probe_shutdown_record_cannot_expand_the_runtime_allowlist() {
    let cwd = Path::new("/tree");
    let complete = r#"openat(AT_FDCWD, "/known/runtime", O_RDONLY) = 3</known/runtime>"#;
    let detached = format!("{complete}\n???( <detached ...>\n");
    let expected = parse_trace(complete, cwd, "12", TraceSource::IndependentRuntime, true);
    assert_eq!(
        parse_trace(&detached, cwd, "12", TraceSource::IndependentRuntime, true),
        expected
    );
    // The marker alone supplies no permission to read any path.
    let empty = parse_trace(
        "???( <detached ...>\n",
        cwd,
        "12",
        TraceSource::IndependentRuntime,
        true,
    );
    assert!(empty.0.is_empty() && empty.1.is_empty());
}

#[test]
fn incomplete_builder_or_named_file_records_still_fail_closed() {
    let cwd = Path::new("/tree");
    let complete = r#"openat(AT_FDCWD, "/outside/secret", O_RDONLY) = 3</outside/secret>"#;
    for (text, source, succeeded) in [
        (
            format!("{complete}\n???( <detached ...>\n"),
            TraceSource::Builder,
            true,
        ),
        (
            "???( <detached ...>\n".into(),
            TraceSource::IndependentRuntime,
            false,
        ),
        (
            format!("???( <detached ...>\n{complete}\n"),
            TraceSource::IndependentRuntime,
            true,
        ),
        (
            "openat( <detached ...>\n".into(),
            TraceSource::IndependentRuntime,
            true,
        ),
        (
            "openat(AT_FDCWD, \"/outside/secret\", O_RDONLY <detached ...>\n".into(),
            TraceSource::IndependentRuntime,
            true,
        ),
    ] {
        assert!(
            std::panic::catch_unwind(|| parse_trace(&text, cwd, "12", source, succeeded)).is_err(),
            "accepted incomplete trace: {text}"
        );
    }
    // A filename containing the marker is still an audited read.
    let line = r#"openat(AT_FDCWD, "???( <detached ...>", O_RDONLY) = -1 ENOENT"#;
    let (reads, _) = parse_trace(line, cwd, "12", TraceSource::Builder, true);
    assert_eq!(reads, [cwd.join("???( <detached ...>")].into());
}

/// A Git repository of untracked files only (`--others` lists them, so no
/// commit or identity is needed) and the build tree mirrored from it.
struct Mirror {
    dir: psiv_testkit::TempDir,
    repo: PathBuf,
    tree: PathBuf,
}

/// The time [`Mirror::backdate`] gives an entry: older than any rewrite.
const OLD: u64 = 1_000_000_000;

impl Mirror {
    fn new(label: &str) -> Self {
        let dir = psiv_testkit::scratch_dir(label);
        let repo = dir.join("repo");
        std::fs::create_dir(&repo).unwrap();
        checked(Command::new("git").current_dir(&repo).args(["init", "-q"]));
        let tree = dir.join("tree");
        Self { dir, repo, tree }
    }

    fn write(&self, name: &str, bytes: &str) {
        let path = self.repo.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn link(&self, name: &str, target: &str) {
        std::os::unix::fs::symlink(target, self.repo.join(name)).unwrap();
    }

    fn sync(&self) {
        sync_tree(&self.repo, &self.tree);
    }

    /// Sets each tree entry's own modification time (a link's, not its
    /// target's) to [`OLD`], as an earlier build would have found it.
    fn backdate(&self, names: &[&str]) {
        for name in names {
            checked(
                Command::new("touch")
                    .args(["-h", "-d", &format!("@{OLD}")])
                    .arg(self.tree.join(name)),
            );
        }
    }

    fn untouched(&self, name: &str) -> bool {
        let meta = self.tree.join(name).symlink_metadata().unwrap();
        meta.modified().unwrap() == std::time::UNIX_EPOCH + std::time::Duration::from_secs(OLD)
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.tree.join(name)).unwrap()
    }

    /// Every entry under the tree, never following a link: `dir/`, `file`,
    /// or `link -> target`.
    fn listing(&self) -> BTreeSet<String> {
        fn walk(root: &Path, dir: &Path, out: &mut BTreeSet<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let name = path.strip_prefix(root).unwrap().to_str().unwrap();
                let meta = path.symlink_metadata().unwrap();
                if meta.is_symlink() {
                    let target = std::fs::read_link(&path).unwrap();
                    out.insert(format!("{name} -> {}", target.display()));
                } else if meta.is_dir() {
                    out.insert(format!("{name}/"));
                    walk(root, &path, out);
                } else {
                    out.insert(name.to_owned());
                }
            }
        }
        let mut out = BTreeSet::new();
        walk(&self.tree, &self.tree, &mut out);
        out
    }
}

fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn sync_tree_mirrors_unignored_files_and_leaves_unchanged_entries_untouched() {
    let m = Mirror::new("sync-unchanged");
    m.write("a.txt", "alpha");
    m.write("dir/b.txt", "bravo");
    m.link("to-a", "a.txt");
    // An ignored local input, as the ROM is, never enters the build tree.
    m.write(".gitignore", "*.rom\n");
    m.write("local.rom", "cartridge");
    m.sync();
    let all = [".gitignore", "a.txt", "dir/b.txt", "to-a"];
    assert_eq!(
        m.listing(),
        [".gitignore", "a.txt", "dir/", "dir/b.txt", "to-a -> a.txt"]
            .map(String::from)
            .into()
    );
    m.backdate(&all);
    m.sync();
    for name in all {
        assert!(m.untouched(name), "{name} was rewritten unchanged");
    }
    assert_eq!(m.read("a.txt"), "alpha");
    assert_eq!(m.read("dir/b.txt"), "bravo");
}

#[test]
fn sync_tree_rewrites_changed_bytes_and_modes_with_a_new_mtime() {
    let m = Mirror::new("sync-changed");
    m.write("a.txt", "alpha");
    m.write("b.txt", "bravo");
    m.write("run.sh", "echo");
    set_mode(&m.repo.join("run.sh"), 0o644);
    m.sync();
    m.backdate(&["a.txt", "b.txt", "run.sh"]);
    // The same length, so only the bytes say the file changed.
    m.write("a.txt", "ALPHA");
    set_mode(&m.repo.join("run.sh"), 0o755);
    m.sync();
    assert_eq!(m.read("a.txt"), "ALPHA");
    assert!(!m.untouched("a.txt"), "a.txt kept the old build's time");
    assert!(m.untouched("b.txt"), "b.txt was rewritten unchanged");
    use std::os::unix::fs::PermissionsExt;
    let mode = m
        .tree
        .join("run.sh")
        .metadata()
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o7777, 0o755);
    assert!(!m.untouched("run.sh"), "run.sh kept the old build's time");
}

#[test]
fn sync_tree_removes_deleted_stray_and_planted_entries_and_empty_directories() {
    let m = Mirror::new("sync-stray");
    m.write("keep.txt", "keep");
    m.write("gone/only.txt", "gone");
    m.write("deep/y.txt", "y");
    m.write("deep/er/x.txt", "x");
    m.sync();
    std::fs::remove_dir_all(m.repo.join("gone")).unwrap();
    std::fs::remove_dir_all(m.repo.join("deep/er")).unwrap();
    let outside = m.dir.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("precious.txt"), "precious").unwrap();
    let plant = |name: &str| {
        let path = m.tree.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "{}").unwrap();
    };
    plant("stray.txt");
    plant("planted/nested/capture.json");
    plant("deep/stray.json");
    std::fs::create_dir_all(m.tree.join("empty/hollow")).unwrap();
    std::fs::create_dir(m.tree.join("deep/hollow")).unwrap();
    std::os::unix::fs::symlink(&outside, m.tree.join("escape")).unwrap();
    std::os::unix::fs::symlink(&outside, m.tree.join("deep/escape")).unwrap();
    m.sync();
    assert_eq!(
        m.listing(),
        ["deep/", "deep/y.txt", "keep.txt"].map(String::from).into()
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("precious.txt")).unwrap(),
        "precious"
    );
}

#[test]
fn sync_tree_adds_new_files_and_swaps_files_and_directories() {
    let m = Mirror::new("sync-added");
    m.write("a", "file");
    m.write("b/inner.txt", "inner");
    m.sync();
    std::fs::remove_file(m.repo.join("a")).unwrap();
    m.write("a/inner.txt", "now a directory");
    std::fs::remove_dir_all(m.repo.join("b")).unwrap();
    m.write("b", "now a file");
    m.write("new/dir/c.txt", "charlie");
    m.sync();
    assert_eq!(
        m.listing(),
        [
            "a/",
            "a/inner.txt",
            "b",
            "new/",
            "new/dir/",
            "new/dir/c.txt"
        ]
        .map(String::from)
        .into()
    );
    assert_eq!(m.read("a/inner.txt"), "now a directory");
    assert_eq!(m.read("b"), "now a file");
    assert_eq!(m.read("new/dir/c.txt"), "charlie");
}

#[test]
fn sync_tree_mirrors_links_by_target_and_never_writes_through_them() {
    let m = Mirror::new("sync-links");
    m.write("a.txt", "alpha");
    m.write("b.txt", "bravo");
    m.link("to-a", "a.txt");
    m.link("moves", "a.txt");
    m.write("was-file", "plain");
    m.link("was-link", "b.txt");
    m.write("same", "alpha");
    m.write("sub/y.txt", "y");
    m.sync();
    m.backdate(&["a.txt", "b.txt", "to-a", "moves", "was-file", "was-link"]);
    std::fs::remove_file(m.repo.join("moves")).unwrap();
    m.link("moves", "b.txt");
    std::fs::remove_file(m.repo.join("was-file")).unwrap();
    m.link("was-file", "a.txt");
    std::fs::remove_file(m.repo.join("was-link")).unwrap();
    // As long as b.txt, so a write through the old link would show there.
    m.write("was-link", "fresh");
    // The wrong kind with the right bytes: a link to a file equal to `same`.
    std::fs::remove_file(m.tree.join("same")).unwrap();
    std::os::unix::fs::symlink("a.txt", m.tree.join("same")).unwrap();
    // A wanted directory replaced by a link to one outside the tree.
    let outside = m.dir.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("y.txt"), "y").unwrap();
    std::fs::write(outside.join("precious.txt"), "precious").unwrap();
    std::fs::remove_dir_all(m.tree.join("sub")).unwrap();
    std::os::unix::fs::symlink(&outside, m.tree.join("sub")).unwrap();
    m.sync();
    assert_eq!(
        m.listing(),
        [
            "a.txt",
            "b.txt",
            "moves -> b.txt",
            "same",
            "sub/",
            "sub/y.txt",
            "to-a -> a.txt",
            "was-file -> a.txt",
            "was-link",
        ]
        .map(String::from)
        .into()
    );
    assert!(m.untouched("to-a"), "an unchanged link was replaced");
    assert!(!m.untouched("moves"), "a retargeted link kept its time");
    assert_eq!(m.read("was-link"), "fresh");
    assert_eq!(m.read("same"), "alpha");
    for name in ["a.txt", "b.txt"] {
        assert!(m.untouched(name), "{name} was written through a link");
    }
    assert_eq!(m.read("b.txt"), "bravo");
    for (name, bytes) in [("y.txt", "y"), ("precious.txt", "precious")] {
        assert_eq!(std::fs::read_to_string(outside.join(name)).unwrap(), bytes);
    }
}
