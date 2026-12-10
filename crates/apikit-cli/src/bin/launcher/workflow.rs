//! Daily build/dev commands over the existing Cargo, observer and child owners.

use super::*;
use clap::{Args, Parser};

#[derive(Args, Debug, Default)]
pub(super) struct CargoOptions {
    #[arg(long)]
    release: bool,
    #[arg(long)]
    locked: bool,
    #[arg(long)]
    offline: bool,
    #[arg(long, value_name = "CSV")]
    features: Vec<String>,
    #[arg(long)]
    no_default_features: bool,
}

impl CargoOptions {
    pub(super) fn configure(&self, command: &mut Command) {
        for (enabled, flag) in [
            (self.release, "--release"),
            (self.locked, "--locked"),
            (self.offline, "--offline"),
            (self.no_default_features, "--no-default-features"),
        ] {
            if enabled {
                command.arg(flag);
            }
        }
        for features in &self.features {
            command.arg("--features").arg(features);
        }
    }
    fn profile(&self) -> &'static str {
        if self.release {
            "release"
        } else {
            "dev"
        }
    }
}

#[derive(Parser, Debug)]
#[command(
    name = "apikit build",
    about = "Build and report the exact Cargo-emitted application executable"
)]
struct BuildArgs {
    #[command(flatten)]
    cargo: CargoOptions,
    #[arg(long, default_value_t = 600_000, value_parser = clap::value_parser!(u64).range(1..=3_600_000))]
    build_timeout_ms: u64,
    #[arg(long)]
    json: bool,
}

#[derive(Parser, Debug)]
#[command(
    name = "apikit dev",
    about = "Build, serve and restart on source changes using the existing watcher"
)]
struct DevArgs {
    #[command(flatten)]
    cargo: CargoOptions,
    /// Build and serve once; do not watch for edits.
    #[arg(long)]
    once: bool,
    #[arg(long, default_value_t = 500, value_parser = clap::value_parser!(u64).range(50..=60_000))]
    poll_ms: u64,
    #[arg(long, default_value_t = 250, value_parser = clap::value_parser!(u64).range(0..=60_000))]
    debounce_ms: u64,
    #[arg(long, default_value_t = 600_000, value_parser = clap::value_parser!(u64).range(1..=3_600_000))]
    build_timeout_ms: u64,
    /// Optional per-server deadline for bounded sessions and CI. Timeout exits 3.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..=3_600_000))]
    run_timeout_ms: Option<u64>,
    #[arg(long)]
    json: bool,
    /// Embedded serve arguments, after --. No alternate command is executed.
    #[arg(last = true)]
    serve_args: Vec<OsString>,
}

pub(super) fn handles(command: &OsStr) -> bool {
    command == "build" || command == "dev"
}

fn parse_workflow<T: Parser>(args: &[OsString]) -> Result<Option<T>, LaunchError> {
    match T::try_parse_from(args) {
        Ok(args) => Ok(Some(args)),
        Err(error)
            if matches!(
                error.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) =>
        {
            error.print().map_err(|_| {
                LaunchError::runtime("stdout_failed", "could not write command help")
            })?;
            Ok(None)
        }
        Err(_) => Err(LaunchError::usage(
            "invalid workflow arguments; use build --help or dev --help",
        )),
    }
}

pub(super) async fn run(launch: &Launch) -> Result<u8, LaunchError> {
    let mut shutdown = Shutdown::new()?;
    if launch.args[0] == "build" {
        let Some(args) = parse_workflow::<BuildArgs>(&launch.args)? else {
            return Ok(0);
        };
        let executable = build_with_options(
            launch,
            &args.cargo,
            Duration::from_millis(args.build_timeout_ms),
            &mut shutdown,
            None,
        )
        .await?;
        if args.json {
            println!(
                "{}",
                json!({"report_version":1,"command":"build","ok":true,"exit_code":0,
                "executable":executable,"profile":args.cargo.profile(),"executed":false})
            );
        } else {
            println!("built {} ({})", executable.display(), args.cargo.profile());
        }
        Ok(0)
    } else {
        let Some(args) = parse_workflow::<DevArgs>(&launch.args)? else {
            return Ok(0);
        };
        validate_serve_args(&args.serve_args)?;
        dev(launch, &args, &mut shutdown).await
    }
}

fn validate_serve_args(args: &[OsString]) -> Result<(), LaunchError> {
    if args.is_empty() {
        return Ok(());
    }
    let address = match args {
        [name, value] if name == "--addr" => value.to_str(),
        [option] => option
            .to_str()
            .and_then(|option| option.strip_prefix("--addr=")),
        _ => None,
    };
    if address
        .and_then(|address| address.parse::<std::net::SocketAddr>().ok())
        .is_none()
    {
        return Err(LaunchError::usage(
            "dev accepts only -- --addr IP:PORT as server arguments",
        ));
    }
    Ok(())
}

fn event(machine: bool, name: &'static str, cycle: u64, code: u8, extra: Value) {
    if machine {
        let mut report = json!({"report_version":1,"command":"dev","ok":code == 0,
            "exit_code":code,"event":name,"cycle":cycle});
        if let Some(fields) = extra.as_object() {
            for (key, value) in fields {
                report[key] = value.clone();
            }
        }
        println!("{report}");
        // A parent consuming NDJSON must see a started event while the server runs.
        let _ = std::io::stdout().flush();
    } else {
        eprintln!("dev cycle {cycle}: {name}");
    }
}

async fn dev(launch: &Launch, args: &DevArgs, shutdown: &mut Shutdown) -> Result<u8, LaunchError> {
    let root = std::env::current_dir().map_err(|_| {
        LaunchError::runtime(
            "watch_scan_failed",
            "could not locate the project directory",
        )
    })?;
    let mut observer = Observation {
        snapshot: snapshot(&root)?,
        root,
        poll: Duration::from_millis(args.poll_ms),
        dirty: false,
        last_change: Instant::now(),
    };
    let mut cycle = 0;
    loop {
        if observer.dirty {
            debounce(
                &mut observer,
                Duration::from_millis(args.debounce_ms),
                shutdown,
            )
            .await?;
        }
        observer.dirty = false;
        cycle += 1;
        event(args.json, "building", cycle, 2, json!({"executed":false}));
        let executable = match build_with_options(
            launch,
            &args.cargo,
            Duration::from_millis(args.build_timeout_ms),
            shutdown,
            Some(&mut observer),
        )
        .await
        {
            Ok(executable) => executable,
            Err(error) if error.kind == "build_failed" && !args.once => {
                error_report(args.json, "dev", &error);
                if !observer.dirty {
                    wait_for_change(&mut observer, shutdown).await?;
                }
                continue;
            }
            Err(error) => return Err(error),
        };
        observer.observe()?;
        if observer.dirty {
            event(args.json, "superseded", cycle, 2, json!({"executed":false}));
            if args.once {
                return Err(LaunchError {
                    code: 2,
                    kind: "dev_superseded",
                    message: "sources changed during build; no server was launched",
                    phase: "dev",
                });
            }
            continue;
        }
        let outcome = serve(&executable, args, &mut observer, shutdown, cycle).await?;
        match outcome {
            ServerEnd::Changed => {
                event(args.json, "restarting", cycle, 2, json!({"executed":true}))
            }
            ServerEnd::Interrupted => {
                event(
                    args.json,
                    "stopped",
                    cycle,
                    0,
                    json!({"executed":true,"reason":"requested_shutdown"}),
                );
                return Ok(0);
            }
            ServerEnd::Exited(code) => {
                event(
                    args.json,
                    "stopped",
                    cycle,
                    code,
                    json!({"executed":true,"reason":"application_exit"}),
                );
                if args.once || code != 0 {
                    return Ok(code);
                }
                wait_for_change(&mut observer, shutdown).await?;
            }
        }
    }
}

enum ServerEnd {
    Changed,
    Interrupted,
    Exited(u8),
}

/// On Unix request the embedded server's normal SIGTERM cleanup first. On
/// Windows the portable Tokio API provides forced termination only. Both paths
/// await the old direct child's exit before another build/server may start.
async fn stop_server(child: &mut Child) -> Result<(), LaunchError> {
    #[cfg(unix)]
    if let Some(id) = child.id() {
        let mut signal = Command::new("kill");
        signal
            .arg("-TERM")
            .arg(id.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let _ = tokio::time::timeout(Duration::from_secs(1), signal.status()).await;
        if let Ok(Ok(status)) = tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
            if status.code().is_some_and(|code| code != 0) {
                return Err(LaunchError::runtime(
                    "dev_cleanup_failed",
                    "development server reported a failure while shutting down",
                ));
            }
            return Ok(());
        }
    }
    let _ = child.start_kill();
    match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
        Ok(Ok(_)) => Ok(()),
        _ => Err(LaunchError::runtime(
            "dev_cleanup_failed",
            "could not confirm server exit; no replacement process was launched",
        )),
    }
}

async fn serve(
    executable: &Path,
    args: &DevArgs,
    observer: &mut Observation,
    shutdown: &mut Shutdown,
    cycle: u64,
) -> Result<ServerEnd, LaunchError> {
    let mut command = Command::new(executable);
    command
        .arg("serve")
        .args(&args.serve_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|_| {
        LaunchError::runtime(
            "process_start_failed",
            "could not start the development server",
        )
    })?;
    let mut stdout = child.stdout.take().expect("piped server stdout");
    event(
        args.json,
        "started",
        cycle,
        2,
        json!({"executed":true,"pid":child.id(),"readiness":"not_probed"}),
    );
    let output = async move {
        let mut total = 0usize;
        let mut buffer = [0u8; 8192];
        loop {
            let count = stdout.read(&mut buffer).await.map_err(|_| ())?;
            if count == 0 {
                return Ok::<_, ()>(());
            }
            total = total.saturating_add(count);
            if total > APP_OUTPUT_LIMIT {
                return Err(());
            }
            std::io::stderr()
                .write_all(&buffer[..count])
                .map_err(|_| ())?;
        }
    };
    tokio::pin!(output);
    let deadline = async {
        match args.run_timeout_ms {
            Some(ms) => tokio::time::sleep(Duration::from_millis(ms)).await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(deadline);
    let mut output_done = false;
    let mut next_scan = Instant::now() + observer.poll;
    let mut already_exited = false;
    let result = loop {
        tokio::select! {
            status = child.wait() => {
                break match status {
                    Ok(status) => {
                        already_exited = true;
                        status.code().and_then(|code| u8::try_from(code).ok()).filter(|code| *code <= 3)
                            .map(ServerEnd::Exited).ok_or_else(|| LaunchError::runtime("application_failed","development server did not return a supported exit status"))
                    },
                    Err(_) => Err(LaunchError::runtime("process_wait_failed","could not wait for the development server")),
                };
            },
            _ = shutdown.cancelled() => break Ok(ServerEnd::Interrupted),
            _ = &mut deadline => break Err(LaunchError::runtime("process_deadline_exceeded","development server deadline exceeded; inspect completed side effects before restarting")),
            result = &mut output, if !output_done => match result {
                Ok(()) => output_done = true,
                Err(()) => break Err(LaunchError::runtime("process_output_failed","development server output exceeded its limit or could not be read")),
            },
            _ = tokio::time::sleep_until(next_scan), if !args.once => {
                if let Err(error) = observer.observe() { break Err(error); }
                if observer.dirty { break Ok(ServerEnd::Changed); }
                next_scan = Instant::now() + observer.poll;
            },
        }
    };
    if !already_exited {
        stop_server(&mut child).await?;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(|value| OsString::from(*value)).collect()
    }

    #[test]
    fn build_flags_are_forwarded_without_replacing_cargo_metadata_or_target_selection() {
        let args = BuildArgs::try_parse_from(args(&[
            "build",
            "--release",
            "--locked",
            "--offline",
            "--features",
            "app/sql,app/auth",
            "--no-default-features",
            "--json",
        ]))
        .unwrap();
        let mut command = Command::new("cargo");
        args.cargo.configure(&mut command);
        let forwarded: Vec<_> = command.as_std().get_args().collect();
        assert_eq!(
            forwarded,
            vec![
                "--release",
                "--locked",
                "--offline",
                "--no-default-features",
                "--features",
                "app/sql,app/auth"
            ]
        );
        assert!(args.json);
        for invalid in [
            vec!["build", "--message-format", "human"],
            vec!["build", "--build-timeout-ms", "0"],
            vec!["build", "--manifest-path", "other/Cargo.toml"],
        ] {
            assert!(BuildArgs::try_parse_from(invalid).is_err());
        }
    }

    #[test]
    fn dev_accepts_bounded_server_options_and_cannot_run_arbitrary_embedded_commands() {
        let parsed = DevArgs::try_parse_from(args(&[
            "dev",
            "--once",
            "--run-timeout-ms",
            "1000",
            "--json",
            "--",
            "--addr",
            "127.0.0.1:0",
        ]))
        .unwrap();
        assert!(parsed.once && parsed.json);
        assert!(validate_serve_args(&parsed.serve_args).is_ok());
        for invalid in [
            vec!["test", "--all"],
            vec!["--addr", "bad"],
            vec!["--help"],
            vec!["--addr", "127.0.0.1:0", "--json"],
        ] {
            assert!(validate_serve_args(&args(&invalid)).is_err());
        }
        assert!(DevArgs::try_parse_from(["dev", "--poll-ms", "0"]).is_err());
    }

    #[test]
    fn development_child_fixture() {
        if std::env::var_os("APIKIT_DEV_TEST_CHILD").is_some() {
            std::thread::sleep(Duration::from_secs(30));
        }
    }

    #[tokio::test]
    async fn stopping_a_development_child_confirms_exit_before_returning() {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "launcher::workflow::tests::development_child_fixture",
                "--nocapture",
            ])
            .env("APIKIT_DEV_TEST_CHILD", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        stop_server(&mut child).await.unwrap();
        assert!(child.try_wait().unwrap().is_some());
    }
}
