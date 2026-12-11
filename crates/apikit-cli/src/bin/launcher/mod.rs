//! Build the embedded application and run the artifact Cargo actually produced.
//! Watch owns one child at a time and never runs an old binary after build failure.

mod bench;
mod scaffold;
mod workflow;

use serde_json::{json, Value};
use std::{
    collections::{hash_map::DefaultHasher, BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    hash::Hasher,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{ExitCode, ExitStatus, Stdio},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
    time::Instant,
};

const BUILD_OUTPUT_LIMIT: usize = 32 * 1024 * 1024;
const APP_OUTPUT_LIMIT: usize = 8 * 1024 * 1024;
const BUILD_TIMEOUT: Duration = Duration::from_secs(600);
const RUN_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_WATCH_ENTRIES: usize = 20_000;
const MAX_WATCH_BYTES: u64 = 64 * 1024 * 1024;
const MAX_WATCH_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CHANGED_PATHS: usize = 256;

#[derive(Debug)]
struct LaunchError {
    code: u8,
    kind: &'static str,
    message: &'static str,
    phase: &'static str,
}

impl LaunchError {
    fn usage(message: &'static str) -> Self {
        Self {
            code: 2,
            kind: "invalid_usage",
            message,
            phase: "arguments",
        }
    }
    fn runtime(kind: &'static str, message: &'static str) -> Self {
        Self {
            code: 3,
            kind,
            message,
            phase: "launcher",
        }
    }
    fn phase(mut self, phase: &'static str) -> Self {
        self.phase = phase;
        self
    }
}

#[derive(Clone, Debug)]
struct WatchOptions {
    once: bool,
    poll: Duration,
    debounce: Duration,
    build_timeout: Duration,
    run_timeout: Duration,
}

impl Default for WatchOptions {
    fn default() -> Self {
        Self {
            once: false,
            poll: Duration::from_millis(500),
            debounce: Duration::from_millis(250),
            build_timeout: BUILD_TIMEOUT,
            run_timeout: RUN_TIMEOUT,
        }
    }
}

#[derive(Clone, Debug)]
struct Launch {
    binary: Option<OsString>,
    args: Vec<OsString>,
    watch: Option<WatchOptions>,
}

impl Launch {
    fn machine(&self) -> bool {
        self.args.iter().any(|arg| arg == "--json")
    }
}

fn parse(args: Vec<OsString>) -> Result<Option<Launch>, LaunchError> {
    let mut args = args.into_iter().peekable();
    let binary = if args.peek().is_some_and(|arg| arg == "--bin") {
        args.next();
        let binary = args
            .next()
            .ok_or_else(|| LaunchError::usage("--bin requires an application binary name"))?;
        if binary
            .to_str()
            .is_none_or(|value| value.is_empty() || value.starts_with('-') || value == "apikit")
        {
            return Err(LaunchError::usage(
                "--bin must name an application binary, not the apikit launcher",
            ));
        }
        Some(binary)
    } else {
        None
    };
    if args.peek().is_none()
        || (binary.is_none()
            && args
                .peek()
                .is_some_and(|arg| arg == "--help" || arg == "-h"))
    {
        return Ok(None);
    }
    if args.peek().is_none_or(|arg| arg != "watch") {
        return Ok(Some(Launch {
            binary,
            args: args.collect(),
            watch: None,
        }));
    }
    args.next();
    let mut watch = WatchOptions::default();
    while let Some(arg) = args.next() {
        if arg == "--" {
            break;
        }
        if arg == "--help" || arg == "-h" {
            return Ok(None);
        }
        if arg == "--once" {
            watch.once = true;
            continue;
        }
        let name = arg
            .to_str()
            .ok_or_else(|| LaunchError::usage("invalid watch option"))?;
        if !matches!(
            name,
            "--poll-ms" | "--debounce-ms" | "--build-timeout-ms" | "--run-timeout-ms"
        ) {
            return Err(LaunchError::usage(
                "unknown watch option; put application arguments after --",
            ));
        }
        let value = args
            .next()
            .and_then(|value| value.to_str().and_then(|v| v.parse::<u64>().ok()))
            .ok_or_else(|| {
                LaunchError::usage("watch timing options require integer milliseconds")
            })?;
        let (minimum, maximum) = match name {
            "--poll-ms" => (50, 60_000),
            "--debounce-ms" => (0, 60_000),
            _ => (1, 3_600_000),
        };
        if !(minimum..=maximum).contains(&value) {
            return Err(LaunchError::usage(
                "watch timing option is outside its supported bounds",
            ));
        }
        let value = Duration::from_millis(value);
        match name {
            "--poll-ms" => watch.poll = value,
            "--debounce-ms" => watch.debounce = value,
            "--build-timeout-ms" => watch.build_timeout = value,
            _ => watch.run_timeout = value,
        }
    }
    let mut args: Vec<_> = args.collect();
    if args.is_empty() {
        args = vec!["test".into(), "--all".into()];
    }
    if args.first().is_none_or(|arg| arg != "test")
        || !args.iter().any(|arg| arg == "--all")
        || args.iter().any(|arg| {
            arg.to_str().is_some_and(|arg| {
                arg == "--case"
                    || arg.starts_with("--case=")
                    || arg == "--changed"
                    || arg.starts_with("--changed=")
                    || matches!(arg, "--list" | "--help" | "-h" | "--version" | "-V")
                    || arg.starts_with("--list=")
            })
        })
    {
        return Err(LaunchError::usage(
            "watch requires executing test --all without filters, inventory, help or version flags",
        ));
    }
    Ok(Some(Launch {
        binary,
        args,
        watch: Some(watch),
    }))
}

fn help() {
    println!("apikit new NAME --template minimal|sql|enterprise [--path DIR] [--apikit-path REPO | --apikit-rev SHA] [--dry-run]\napikit add module NAME [--path PROJECT]\napikit generate endpoint NAME --module MODULE --method GET --route /path --access public\napikit [--bin APP] build [--release] [--locked] [--features CSV] [--json]\napikit [--bin APP] dev [--once] [--json] [--run-timeout-ms N] [--shutdown-timeout-ms N] -- --addr 127.0.0.1:8080\napikit bench --variant LABEL=LOCAL_BINARY --out NEW_DIR [--harness benchmarks/run.py] [--plan] [--json]\napikit [--bin APP] <command> [args]\nEmbedded commands: serve, routes, discover, check, doctor, health, openapi, contract, call, trace, test, migrate; jobs when compiled\n\napikit [--bin APP] watch [--once] [--poll-ms N] [--debounce-ms N]\n    [--build-timeout-ms N] [--run-timeout-ms N] -- test --all [args]\n\nWatch uses a fresh Cargo build and serial execution. The first run covers all fixtures; subsequent edits use the application dependency map with conservative full fallback.\nDefault poll/debounce: 500/250 ms; build/run deadlines: 600000/120000 ms.\nDev reuses the same watcher and Cargo artifact selection, stopping the old server before rebuilding.\nRun from the workspace root. Supply --bin when more than one app binary exists.\nMachine watch/dev output is NDJSON. Generation, build and bench emit one versioned JSON report. Bench delegates to the existing Linux harness and requires prebuilt owned local fixtures; bench --help lists bounded settings.\nExample: apikit --bin quickstart watch --once -- test --all --json");
}

fn error_report(machine: bool, command: &str, error: &LaunchError) {
    if machine {
        println!(
            "{}",
            json!({"report_version": 1, "command": command, "ok": false,
            "exit_code": error.code, "reason": error.kind, "phase": error.phase, "error": error.message})
        );
    } else {
        eprintln!("error: {}", error.message);
    }
}

#[tokio::main(flavor = "current_thread")]
pub(super) async fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let machine = args.iter().any(|arg| arg == "--json");
    let launch = match parse(args) {
        Ok(Some(launch)) => launch,
        Ok(None) => {
            help();
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            error_report(machine, "launcher", &error);
            return ExitCode::from(error.code);
        }
    };
    if launch
        .args
        .first()
        .is_some_and(|command| command == "bench")
    {
        return match bench::run(&launch).await {
            Ok(code) => ExitCode::from(code),
            Err(error) => {
                error_report(launch.machine(), "bench", &error);
                ExitCode::from(error.code)
            }
        };
    }
    if launch
        .args
        .first()
        .is_some_and(|command| scaffold::handles(command))
    {
        if launch.args.iter().any(|arg| arg == "--help" || arg == "-h") {
            help();
            return ExitCode::SUCCESS;
        }
        match scaffold::run(&launch.args) {
            Ok(report) => {
                if launch.machine() {
                    println!("{report}");
                } else {
                    println!(
                        "{} {}: {}",
                        report["command"].as_str().unwrap_or("generation"),
                        if report["dry_run"] == true {
                            "planned"
                        } else {
                            "written"
                        },
                        report["path"].as_str().unwrap_or("")
                    );
                    if let Some(files) = report["files"].as_array() {
                        for file in files {
                            println!("  {}", file.as_str().unwrap_or(""));
                        }
                    }
                    if let Some(next) = report["next"].as_str() {
                        println!("{next}");
                    }
                }
                return ExitCode::SUCCESS;
            }
            Err(error) => {
                error_report(
                    launch.machine(),
                    launch.args[0].to_str().unwrap_or("generate"),
                    &error,
                );
                return ExitCode::from(error.code);
            }
        }
    }
    if launch
        .args
        .first()
        .is_some_and(|command| workflow::handles(command))
    {
        return match workflow::run(&launch).await {
            Ok(code) => ExitCode::from(code),
            Err(error) => {
                error_report(
                    launch.machine(),
                    launch.args[0].to_str().unwrap_or("workflow"),
                    &error,
                );
                ExitCode::from(error.code)
            }
        };
    }
    let command = if launch.watch.is_some() {
        "watch"
    } else {
        "launcher"
    };
    let result = async {
        let mut shutdown = Shutdown::new()?;
        if let Some(options) = &launch.watch {
            watch(&launch, options, &mut shutdown).await
        } else {
            let executable = build(&launch, BUILD_TIMEOUT, &mut shutdown, None).await?;
            let timeout = if launch.args.first().is_some_and(|arg| arg == "serve") {
                None
            } else {
                Some(RUN_TIMEOUT)
            };
            let result = run_app(&executable, &launch, timeout, &mut shutdown, None).await?;
            publish(result, launch.machine(), None)
        }
    }
    .await;
    match result {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            error_report(launch.machine(), command, &error);
            ExitCode::from(error.code)
        }
    }
}

struct Shutdown {
    #[cfg(unix)]
    terminate: tokio::signal::unix::Signal,
}

impl Shutdown {
    fn new() -> Result<Self, LaunchError> {
        Ok(Self {
            #[cfg(unix)]
            terminate: tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .map_err(|_| {
                    LaunchError::runtime(
                        "signal_registration_failed",
                        "could not register shutdown signal",
                    )
                })?,
        })
    }
    async fn cancelled(&mut self) {
        #[cfg(unix)]
        tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = self.terminate.recv() => {} }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

struct ProcessOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
}

#[derive(Clone, Copy)]
enum ChildCleanup {
    Forced,
    Application,
    Harness,
}

/// Capture is bounded and drained concurrently with waiting for the process.
/// Output failure, timeout and shutdown trigger kill plus a bounded reap attempt.
/// This owns the direct child; it is not an OS process-tree sandbox.
async fn process(
    command: &mut Command,
    limit: usize,
    timeout: Option<Duration>,
    shutdown: &mut Shutdown,
    mut observation: Option<&mut Observation>,
    cleanup: ChildCleanup,
) -> Result<ProcessOutput, LaunchError> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| {
            LaunchError::runtime(
                "process_start_failed",
                "could not start the requested process",
            )
        })?;
    let stdout = child.stdout.take().expect("piped child stdout");
    let collect = async move {
        let mut bytes = Vec::new();
        stdout
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| ())?;
        if bytes.len() > limit {
            return Err(());
        }
        Ok::<_, ()>(bytes)
    };
    tokio::pin!(collect);
    let deadline = async {
        match timeout {
            Some(duration) => tokio::time::sleep(duration).await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(deadline);
    let mut next_scan = Instant::now();
    let mut status = None;
    let mut output = None;
    let result = loop {
        if status.is_some() && output.is_some() {
            break Ok(ProcessOutput {
                status: status.take().expect("status available"),
                stdout: output.take().expect("output available"),
            });
        }
        tokio::select! {
            result = child.wait(), if status.is_none() => match result {
                Ok(value) => status = Some(value),
                Err(_) => break Err(LaunchError::runtime("process_wait_failed", "could not wait for the child process")),
            },
            result = &mut collect, if output.is_none() => match result {
                Ok(value) => output = Some(value),
                Err(()) => break Err(LaunchError::runtime("process_output_failed", "child output exceeded its limit or could not be read")),
            },
            _ = &mut deadline => break Err(LaunchError::runtime("process_deadline_exceeded", "child process deadline exceeded")),
            _ = shutdown.cancelled() => break Err(LaunchError::runtime("interrupted", "launcher interrupted; no completed result is implied")),
            _ = tokio::time::sleep_until(next_scan), if observation.is_some() => {
                let observer = observation.as_deref_mut().expect("observation enabled");
                if let Err(error) = observer.observe() { break Err(error); }
                next_scan = Instant::now() + observer.poll;
            },
        }
    };
    if let Err(error) = &result {
        if !matches!(cleanup, ChildCleanup::Forced)
            && matches!(error.kind, "interrupted" | "process_deadline_exceeded")
        {
            let stopped = workflow::stop_process(
                &mut child,
                workflow::SHUTDOWN_TIMEOUT,
                matches!(cleanup, ChildCleanup::Application),
            );
            tokio::pin!(stopped);
            let mut output_complete = output.is_some();
            loop {
                tokio::select! {
                    result = &mut stopped => {
                        result?;
                        break;
                    },
                    _ = &mut collect, if !output_complete => output_complete = true,
                }
            }
            return result;
        }
        // Cargo interruption retains its short process grace; application
        // interruption above allows bounded server/task/resource cleanup.
        if error.kind == "interrupted"
            && matches!(
                tokio::time::timeout(Duration::from_secs(5), child.wait()).await,
                Ok(Ok(_))
            )
        {
            return result;
        }
        stop_child(&mut child).await;
    }
    result
}

async fn stop_child(child: &mut Child) {
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
}

async fn build(
    launch: &Launch,
    timeout: Duration,
    shutdown: &mut Shutdown,
    observation: Option<&mut Observation>,
) -> Result<PathBuf, LaunchError> {
    build_with_options(
        launch,
        &workflow::CargoOptions::default(),
        timeout,
        shutdown,
        observation,
    )
    .await
}

async fn build_with_options(
    launch: &Launch,
    options: &workflow::CargoOptions,
    timeout: Duration,
    shutdown: &mut Shutdown,
    observation: Option<&mut Observation>,
) -> Result<PathBuf, LaunchError> {
    let mut cargo = Command::new("cargo");
    cargo.args([
        "build",
        "--quiet",
        "--message-format=json-render-diagnostics",
    ]);
    options.configure(&mut cargo);
    if let Some(binary) = &launch.binary {
        cargo.arg("--bin").arg(binary);
    }
    let output = process(
        &mut cargo,
        BUILD_OUTPUT_LIMIT,
        Some(timeout),
        shutdown,
        observation,
        ChildCleanup::Forced,
    )
    .await
    .map_err(|error| error.phase("build"))?;
    artifact(
        &output.stdout,
        output.status.success(),
        launch.binary.as_deref(),
    )
}

fn artifact(output: &[u8], success: bool, binary: Option<&OsStr>) -> Result<PathBuf, LaunchError> {
    // Cargo may emit an artifact and then fail another package. Its final exit
    // status must be successful before any executable path can be considered.
    if !success {
        return Err(LaunchError::runtime(
            "build_failed",
            "Cargo build failed; application was not run",
        )
        .phase("build"));
    }
    let mut executables = BTreeSet::new();
    for line in output
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.iter().all(u8::is_ascii_whitespace))
    {
        let message: Value = serde_json::from_slice(line).map_err(|_| {
            LaunchError::runtime(
                "invalid_build_output",
                "Cargo did not produce valid build metadata",
            )
            .phase("build")
        })?;
        if message["reason"] != "compiler-artifact" {
            continue;
        }
        let name = message["target"]["name"].as_str().unwrap_or("");
        let is_bin = message["target"]["kind"]
            .as_array()
            .is_some_and(|kinds| kinds.iter().any(|kind| kind == "bin"));
        if !is_bin || name == "apikit" || binary.is_some_and(|binary| binary != OsStr::new(name)) {
            continue;
        }
        if let Some(path) = message["executable"].as_str() {
            executables.insert(PathBuf::from(path));
        }
    }
    if executables.len() != 1 {
        return Err(LaunchError::usage(
            "Cargo must produce exactly one application binary; supply --bin APP",
        )
        .phase("build"));
    }
    let executable = executables.into_iter().next().expect("one executable");
    if let (Some(launcher), Ok(application)) = (
        std::env::current_exe()
            .ok()
            .and_then(|path| path.canonicalize().ok()),
        executable.canonicalize(),
    ) {
        if launcher == application {
            return Err(
                LaunchError::usage("refusing to launch the apikit launcher recursively")
                    .phase("build"),
            );
        }
    }
    Ok(executable)
}

async fn run_app(
    executable: &Path,
    launch: &Launch,
    timeout: Option<Duration>,
    shutdown: &mut Shutdown,
    observation: Option<&mut Observation>,
) -> Result<ProcessOutput, LaunchError> {
    let mut application = Command::new(executable);
    application.args(&launch.args);
    process(
        &mut application,
        APP_OUTPUT_LIMIT,
        timeout,
        shutdown,
        observation,
        ChildCleanup::Application,
    )
    .await
    .map_err(|error| error.phase("application"))
}

fn machine_report(bytes: &[u8], code: u8) -> Result<Value, LaunchError> {
    let report: Value = serde_json::from_slice(bytes).map_err(|_| {
        LaunchError::runtime(
            "invalid_application_report",
            "application stdout was not one JSON report",
        )
    })?;
    if !report.is_object()
        || !report["command"]
            .as_str()
            .is_some_and(|command| !command.trim().is_empty())
        || report["report_version"] != 1
        || report["exit_code"] != code
        || report["ok"] != (code == 0)
    {
        return Err(LaunchError::runtime(
            "invalid_application_report",
            "application JSON version or outcome did not match its exit status",
        ));
    }
    Ok(report)
}

fn publish(
    output: ProcessOutput,
    machine: bool,
    watch: Option<(u64, usize)>,
) -> Result<u8, LaunchError> {
    let code = output
        .status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .filter(|code| *code <= 3)
        .ok_or_else(|| {
            LaunchError::runtime(
                "application_failed",
                "application did not return a supported exit code",
            )
        })?;
    if machine {
        let mut report = machine_report(&output.stdout, code)?;
        if let Some((cycle, changed_path_count)) = watch {
            let selection = report["selection"]["strategy"].as_str().unwrap_or("all");
            let reason = if changed_path_count == 0 {
                "watch_full_suite_fallback"
            } else {
                report["selection"]["reason"]
                    .as_str()
                    .unwrap_or("watch_full_suite_fallback")
            };
            report["watch"] = json!({"cycle": cycle, "selection": selection,
                "reason": reason, "changed_path_count": changed_path_count,
                "requested_selection": if changed_path_count == 0 { "all" } else { "changed" }});
        }
        println!("{report}");
        let _ = std::io::stdout().flush();
    } else {
        std::io::stdout().write_all(&output.stdout).map_err(|_| {
            LaunchError::runtime("stdout_failed", "could not write the application result")
        })?;
    }
    Ok(code)
}

#[derive(Debug, PartialEq, Eq)]
struct FileStamp {
    length: u64,
    permissions: std::fs::Permissions,
    hash: u64,
}
type Snapshot = BTreeMap<PathBuf, FileStamp>;

/// Bounded content fingerprints catch same-size edits and atomic replacements;
/// metadata alone can miss changes on filesystems with coarse timestamps.
fn snapshot(root: &Path) -> Result<Snapshot, LaunchError> {
    let mut files = BTreeMap::new();
    let mut directories = vec![(root.to_owned(), 0usize)];
    let mut bytes_read = 0u64;
    let mut entry_count = 0usize;
    let custom_target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .map(|path| {
            if path.is_absolute() {
                path
            } else {
                root.join(path)
            }
        });
    while let Some((directory, depth)) = directories.pop() {
        if depth > 32 {
            return Err(LaunchError::runtime(
                "watch_limit",
                "watch directory depth exceeds its limit",
            ));
        }
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if depth != 0 && error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                return Err(LaunchError::runtime(
                    "watch_scan_failed",
                    "could not read a watched directory",
                ))
            }
        };
        for entry in entries {
            let entry = entry.map_err(|_| {
                LaunchError::runtime(
                    "watch_scan_failed",
                    "could not read a watched directory entry",
                )
            })?;
            let name = entry.file_name();
            if [".git", "target", "node_modules", ".venv"]
                .iter()
                .any(|ignored| name == OsStr::new(*ignored))
            {
                continue;
            }
            let path = entry.path();
            if custom_target.as_ref().is_some_and(|target| path == *target) {
                continue;
            }
            entry_count += 1;
            if entry_count > MAX_WATCH_ENTRIES {
                return Err(LaunchError::runtime(
                    "watch_limit",
                    "watch file and directory count exceeds its limit",
                ));
            }
            let metadata = match std::fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => {
                    return Err(LaunchError::runtime(
                        "watch_scan_failed",
                        "could not inspect a watched file",
                    ))
                }
            };
            if metadata.is_dir() {
                directories.push((path, depth + 1));
                continue;
            }
            if !metadata.is_file() {
                return Err(LaunchError::runtime("watch_unsupported_path", "watch requires regular files and directories; symlinks and special files are unsupported"));
            }
            if metadata.len() > MAX_WATCH_FILE_BYTES {
                return Err(LaunchError::runtime(
                    "watch_limit",
                    "watch file size exceeds its limit",
                ));
            }
            let file = match std::fs::File::open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => {
                    return Err(LaunchError::runtime(
                        "watch_scan_failed",
                        "could not read a watched file",
                    ))
                }
            };
            let mut file = file.take(MAX_WATCH_FILE_BYTES + 1);
            let mut hash = DefaultHasher::new();
            let mut buffer = [0u8; 8192];
            let mut length = 0u64;
            loop {
                let read = file.read(&mut buffer).map_err(|_| {
                    LaunchError::runtime("watch_scan_failed", "could not read a watched file")
                })?;
                if read == 0 {
                    break;
                }
                length += read as u64;
                bytes_read += read as u64;
                if length > MAX_WATCH_FILE_BYTES || bytes_read > MAX_WATCH_BYTES {
                    return Err(LaunchError::runtime(
                        "watch_limit",
                        "watch total input size exceeds its limit",
                    ));
                }
                hash.write(&buffer[..read]);
            }
            files.insert(
                path,
                FileStamp {
                    length,
                    permissions: metadata.permissions(),
                    hash: hash.finish(),
                },
            );
        }
    }
    Ok(files)
}

struct Observation {
    root: PathBuf,
    poll: Duration,
    snapshot: Snapshot,
    dirty: bool,
    last_change: Instant,
    pending: BTreeSet<PathBuf>,
    full_selection: bool,
}

impl Observation {
    fn observe(&mut self) -> Result<(), LaunchError> {
        let current = snapshot(&self.root)?;
        if current != self.snapshot {
            if !self.full_selection {
                for path in self.snapshot.keys().chain(current.keys()) {
                    if self.snapshot.get(path) != current.get(path) {
                        let relative = path.strip_prefix(&self.root).map_err(|_| {
                            LaunchError::runtime(
                                "watch_scan_failed",
                                "a watched path escaped the workspace directory",
                            )
                        })?;
                        self.pending.insert(relative.to_owned());
                        if self.pending.len() > MAX_CHANGED_PATHS {
                            self.pending.clear();
                            self.full_selection = true;
                            break;
                        }
                    }
                }
            }
            self.snapshot = current;
            self.dirty = true;
            self.last_change = Instant::now();
        }
        Ok(())
    }
}

/// The app's existing selector is authoritative. The launcher never infers
/// dependencies and retains all edits until a current successful result.
fn changed_launch(launch: &Launch, observer: &Observation) -> (Launch, usize) {
    let mut selected = launch.clone();
    if observer.full_selection
        || observer
            .pending
            .iter()
            .map(|path| path.as_os_str().as_encoded_bytes().len() + 11)
            .sum::<usize>()
            > 32 * 1024
    {
        return (selected, 0);
    }
    for path in &observer.pending {
        let mut argument = OsString::from("--changed=");
        argument.push(path.as_os_str());
        selected.args.push(argument);
    }
    (selected, observer.pending.len())
}

async fn wait_for_change(
    observer: &mut Observation,
    shutdown: &mut Shutdown,
) -> Result<(), LaunchError> {
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return Err(LaunchError::runtime("interrupted", "watch stopped")),
            _ = tokio::time::sleep(observer.poll) => observer.observe()?,
        }
        if observer.dirty {
            return Ok(());
        }
    }
}

async fn debounce(
    observer: &mut Observation,
    duration: Duration,
    shutdown: &mut Shutdown,
) -> Result<(), LaunchError> {
    loop {
        let remaining = duration.saturating_sub(observer.last_change.elapsed());
        if remaining.is_zero() {
            return Ok(());
        }
        tokio::select! {
            _ = shutdown.cancelled() => return Err(LaunchError::runtime("interrupted", "watch stopped")),
            _ = tokio::time::sleep(remaining.min(observer.poll)) => observer.observe()?,
        }
    }
}

async fn watch(
    launch: &Launch,
    options: &WatchOptions,
    shutdown: &mut Shutdown,
) -> Result<u8, LaunchError> {
    let root = std::env::current_dir().map_err(|_| {
        LaunchError::runtime(
            "watch_scan_failed",
            "could not locate the workspace directory",
        )
    })?;
    let initial = snapshot(&root)?;
    let mut observer = Observation {
        root,
        poll: options.poll,
        snapshot: initial,
        dirty: false,
        last_change: Instant::now(),
        pending: BTreeSet::new(),
        full_selection: true,
    };
    let mut cycle = 0u64;
    loop {
        if observer.dirty {
            debounce(&mut observer, options.debounce, shutdown).await?;
        }
        observer.dirty = false;
        cycle += 1;
        let (selected, changed_path_count) = changed_launch(launch, &observer);
        if launch.machine() && !options.once {
            println!(
                "{}",
                json!({"report_version": 1, "command": "watch", "ok": false, "exit_code": 2,
                "event": "pending", "cycle": cycle,
                "selection": {"strategy": "all",
                    "reason": if changed_path_count == 0 { "watch_full_suite_fallback" } else { "application_dependency_map_pending" }},
                "changed_path_count": changed_path_count,
                "requested_selection": if changed_path_count == 0 { "all" } else { "changed" }})
            );
            let _ = std::io::stdout().flush();
        }
        eprintln!("watch cycle {cycle}: {changed_path_count} changed paths; application verifies coverage");
        let result: Result<Option<ProcessOutput>, LaunchError> = async {
            let executable =
                build(launch, options.build_timeout, shutdown, Some(&mut observer)).await?;
            observer.observe()?;
            if observer.dirty {
                return Ok(None);
            }
            let result = run_app(
                &executable,
                &selected,
                Some(options.run_timeout),
                shutdown,
                Some(&mut observer),
            )
            .await?;
            observer.observe()?;
            Ok(Some(result))
        }
        .await;
        // Do not start a replacement child after forced termination or an
        // uncertain process state. Compile errors can be retried after edits.
        if result
            .as_ref()
            .is_err_and(|error| error.kind != "build_failed")
        {
            return result.map(|_| 3);
        }
        observer.observe()?;
        if observer.dirty {
            // Finish and reap the old child before starting another. Its stdout
            // stays buffered and is discarded, including any obsolete green.
            eprintln!("watch: sources changed during the cycle; discarding its result");
            if options.once {
                return Err(LaunchError {
                    code: 2,
                    kind: "watch_superseded",
                    message: "sources changed during the watch cycle; rerun for a current result",
                    phase: "watch",
                });
            }
            continue;
        }
        let outcome = match result {
            Ok(Some(output)) => {
                publish(output, launch.machine(), Some((cycle, changed_path_count)))
            }
            Ok(None) => Err(LaunchError::runtime(
                "watch_superseded",
                "watch cycle did not produce a current result",
            )),
            Err(error) => Err(error),
        };
        let code = match outcome {
            Ok(code) => code,
            Err(error) => {
                if options.once {
                    return Err(error);
                }
                error_report(launch.machine(), "watch", &error);
                error.code
            }
        };
        if options.once {
            return Ok(code);
        }
        if code == 0 {
            observer.pending.clear();
            observer.full_selection = false;
        }
        wait_for_change(&mut observer, shutdown).await?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(|value| OsString::from(*value)).collect()
    }

    #[test]
    fn watch_requires_full_suite_and_keeps_write_guard_with_the_app() {
        let parsed = parse(args(&[
            "--bin",
            "demo",
            "watch",
            "--once",
            "--",
            "test",
            "--all",
            "--allow-write",
            "--json",
        ]))
        .unwrap()
        .unwrap();
        assert!(parsed.machine());
        assert!(parsed.watch.unwrap().once);
        for input in [
            vec!["watch", "--", "call", "GET", "/"],
            vec!["watch", "--", "test", "--all", "--case=partial"],
            vec!["watch", "--", "test", "--all", "--changed", "src/route.rs"],
            vec!["watch", "--", "test", "--all", "--list"],
            vec!["watch", "--", "test", "--all", "--help"],
            vec!["watch", "--", "test", "--all", "-h"],
        ] {
            assert_eq!(parse(args(&input)).unwrap_err().code, 2);
        }
    }

    #[test]
    fn timing_bounds_and_missing_values_are_usage_errors() {
        for input in [
            vec!["watch", "--poll-ms", "0"],
            vec!["watch", "--run-timeout-ms"],
            vec!["watch", "--build-timeout-ms", "3600001"],
            vec!["--bin"],
        ] {
            assert_eq!(parse(args(&input)).unwrap_err().code, 2);
        }
        assert!(parse(args(&["watch", "--debounce-ms", "0"]))
            .unwrap()
            .is_some());
    }

    #[test]
    fn failed_build_never_uses_an_artifact_emitted_before_the_failure() {
        let output = br#"{"reason":"compiler-artifact","target":{"name":"demo","kind":["bin"]},"executable":"target/debug/old-demo"}"#;
        assert_eq!(
            artifact(output, false, Some(OsStr::new("demo")))
                .unwrap_err()
                .kind,
            "build_failed"
        );
    }

    #[test]
    fn reports_reject_logs_wrong_versions_and_status_mismatches() {
        assert!(machine_report(
            br#"{"report_version":1,"command":"test","ok":true,"exit_code":0}"#,
            0
        )
        .is_ok());
        for report in [
            br#"log line
{"report_version":1,"command":"test","ok":true,"exit_code":0}"#
                .as_slice(),
            br#"{"report_version":2,"command":"test","ok":true,"exit_code":0}"#.as_slice(),
            br#"{"report_version":1,"command":"test","ok":false,"exit_code":0}"#.as_slice(),
            br#"{"report_version":1,"command":"test","ok":true,"exit_code":1}"#.as_slice(),
            br#"{"report_version":1,"ok":true,"exit_code":0}"#.as_slice(),
            br#"{"report_version":1,"command":" ","ok":true,"exit_code":0}"#.as_slice(),
        ] {
            assert!(machine_report(report, 0).is_err());
        }
    }

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "apikit-watch-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn content_snapshots_detect_edits_additions_and_deletions_but_ignore_build_output() {
        let root = Temp::new();
        std::fs::write(root.0.join("source.rs"), b"old!").unwrap();
        let before = snapshot(&root.0).unwrap();
        std::fs::write(root.0.join("source.rs"), b"new!").unwrap();
        let after = snapshot(&root.0).unwrap();
        assert_ne!(before, after);
        std::fs::create_dir(root.0.join("target")).unwrap();
        std::fs::write(root.0.join("target/output"), b"ignored").unwrap();
        assert_eq!(after, snapshot(&root.0).unwrap());
        std::fs::write(root.0.join("fixture.json"), b"{}").unwrap();
        assert_ne!(after, snapshot(&root.0).unwrap());
        std::fs::remove_file(root.0.join("fixture.json")).unwrap();
        std::fs::remove_file(root.0.join("source.rs")).unwrap();
        assert!(snapshot(&root.0).unwrap().is_empty());
    }

    #[test]
    fn changes_during_a_cycle_stay_dirty_even_after_reversion() {
        let root = Temp::new();
        let path = root.0.join("source.rs");
        std::fs::write(&path, b"before").unwrap();
        let mut observer = Observation {
            root: root.0.clone(),
            poll: Duration::from_millis(50),
            snapshot: snapshot(&root.0).unwrap(),
            dirty: false,
            last_change: Instant::now(),
            pending: BTreeSet::new(),
            full_selection: false,
        };
        std::fs::write(&path, b"during").unwrap();
        observer.observe().unwrap();
        std::fs::write(&path, b"before").unwrap();
        observer.observe().unwrap();
        assert!(observer.dirty);
        assert_eq!(
            observer.pending,
            BTreeSet::from([PathBuf::from("source.rs")])
        );
    }

    #[test]
    fn unchanged_contents_do_not_schedule_another_build() {
        let root = Temp::new();
        let path = root.0.join("source.rs");
        std::fs::write(&path, b"same").unwrap();
        let before = snapshot(&root.0).unwrap();
        std::fs::write(&path, b"same").unwrap();
        assert_eq!(before, snapshot(&root.0).unwrap());
    }

    #[test]
    fn watch_forwards_accumulated_edits_and_deletions_to_the_existing_selector() {
        let root = Temp::new();
        std::fs::write(root.0.join("first.rs"), b"before").unwrap();
        let mut observer = Observation {
            root: root.0.clone(),
            poll: Duration::from_millis(50),
            snapshot: snapshot(&root.0).unwrap(),
            dirty: false,
            last_change: Instant::now(),
            pending: BTreeSet::new(),
            full_selection: false,
        };
        std::fs::write(root.0.join("first.rs"), b"after").unwrap();
        observer.observe().unwrap();
        // Starting another cycle (including after a compile/test failure)
        // clears dirty, but must not forget earlier unverified edits.
        observer.dirty = false;
        std::fs::write(root.0.join("untracked.json"), b"{}").unwrap();
        std::fs::remove_file(root.0.join("first.rs")).unwrap();
        observer.observe().unwrap();
        let launch = parse(args(&["watch", "--", "test", "--all", "--json"]))
            .unwrap()
            .unwrap();
        let (selected, count) = changed_launch(&launch, &observer);
        assert_eq!(count, 2);
        assert_eq!(
            selected.args,
            args(&[
                "test",
                "--all",
                "--json",
                "--changed=first.rs",
                "--changed=untracked.json",
            ])
        );
        observer.full_selection = true;
        assert_eq!(changed_launch(&launch, &observer).0.args, launch.args);
    }

    #[test]
    fn many_accumulated_changes_fall_back_without_unbounded_argument_growth() {
        let root = Temp::new();
        let mut observer = Observation {
            root: root.0.clone(),
            poll: Duration::from_millis(50),
            snapshot: Snapshot::new(),
            dirty: false,
            last_change: Instant::now(),
            pending: BTreeSet::new(),
            full_selection: false,
        };
        for index in 0..=MAX_CHANGED_PATHS {
            std::fs::write(root.0.join(format!("{index}.rs")), b"new").unwrap();
        }
        observer.observe().unwrap();
        assert!(observer.full_selection);
        assert!(observer.pending.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn watcher_rejects_symlinks_instead_of_missing_external_source_changes() {
        let root = Temp::new();
        std::os::unix::fs::symlink("outside", root.0.join("source.rs")).unwrap();
        assert_eq!(
            snapshot(&root.0).unwrap_err().kind,
            "watch_unsupported_path"
        );
    }

    #[test]
    fn child_wait_fixture() {
        if std::env::var_os("APIKIT_WATCH_TEST_CHILD").is_some() {
            std::thread::sleep(Duration::from_secs(30));
        }
    }

    #[tokio::test]
    async fn timed_out_child_is_killed_and_reaped() {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "launcher::tests::child_wait_fixture",
                "--nocapture",
            ])
            .env("APIKIT_WATCH_TEST_CHILD", "1");
        let error = process(
            &mut command,
            8192,
            Some(Duration::from_millis(50)),
            &mut Shutdown::new().unwrap(),
            None,
            ChildCleanup::Forced,
        )
        .await
        .err()
        .unwrap();
        assert_eq!(error.kind, "process_deadline_exceeded");
    }
}
