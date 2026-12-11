//! A bounded launcher adapter for the repository's existing measurement harness.
//! Fixture compilation and all measurement/parity logic stay in benchmarks/.

use super::*;
use clap::{Parser, ValueEnum};

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Mode {
    Compare,
    Allocations,
    Instructions,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Compare => "compare",
            Self::Allocations => "allocations",
            Self::Instructions => "instructions",
        }
    }

    fn report(self) -> &'static str {
        match self {
            Self::Compare => "report.json",
            Self::Allocations => "allocations.json",
            Self::Instructions => "instructions.json",
        }
    }
}

#[derive(Parser, Debug)]
#[command(
    name = "apikit bench",
    about = "Run the existing Linux benchmark harness against owned local fixture binaries",
    after_help = "Build fixtures with benchmarks/build.py first. This command does not rebuild apps, accept remote targets, generate load against production, or prove performance targets. Python 3 is required; allocation/instruction modes also require Valgrind. Output must be a new directory. Use --plan to inspect the command without executing it."
)]
struct BenchArgs {
    #[arg(long, value_enum, default_value = "compare")]
    mode: Mode,
    /// Local repository harness; pass an explicit path outside the checkout root.
    #[arg(long, default_value = "benchmarks/run.py")]
    harness: PathBuf,
    /// Repeatable label=owned-local-binary (at most eight unique labels).
    #[arg(long, required = true, value_name = "LABEL=FILE")]
    variant: Vec<String>,
    /// New output directory. Existing evidence is never overwritten or reused.
    #[arg(long)]
    out: PathBuf,
    #[arg(long, default_value_t = 9, value_parser = clap::value_parser!(u32).range(1..=30))]
    trials: u32,
    #[arg(long, default_value_t = 5.0)]
    seconds: f64,
    #[arg(long, default_value_t = 2.0)]
    warmup: f64,
    #[arg(long, default_value_t = 16, value_parser = clap::value_parser!(u32).range(1..=128))]
    concurrency: u32,
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u32).range(1..=8))]
    client_workers: u32,
    #[arg(long, default_value_t = 2000, value_parser = clap::value_parser!(u32).range(100..=20000))]
    requests: u32,
    /// One existing scenario, useful for smoke checks; not performance acceptance.
    #[arg(long)]
    quick: bool,
    /// Exercise the existing active auth/cache/SQLite/schema fixture profile.
    #[arg(long)]
    active: bool,
    /// Total harness deadline; owned cleanup receives up to 60 seconds more.
    #[arg(long, default_value_t = 3_600_000, value_parser = clap::value_parser!(u64).range(1..=3_600_000))]
    timeout_ms: u64,
    #[arg(long)]
    plan: bool,
    #[arg(long)]
    json: bool,
}

fn validate(args: &BenchArgs) -> Result<Vec<(String, PathBuf)>, LaunchError> {
    if !(0.1..=60.0).contains(&args.seconds)
        || !(0.1..=10.0).contains(&args.warmup)
        || args.client_workers > args.concurrency
        || args.variant.is_empty()
        || args.variant.len() > 8
        || args.harness.to_str().is_none()
        || args.out.to_str().is_none()
    {
        return Err(LaunchError::usage(
            "bench requires bounded durations, workers <= concurrency and one to eight variants",
        ));
    }
    regular_file(&args.harness, "bench_harness_missing")?;
    if std::fs::symlink_metadata(&args.out).is_ok() {
        return Err(LaunchError::usage(
            "bench --out must be a new directory; retain previous evidence under its original path",
        ));
    }
    let mut labels = BTreeSet::new();
    args.variant
        .iter()
        .map(|variant| {
            let (label, file) = variant.split_once('=').ok_or_else(|| {
                LaunchError::usage("bench --variant requires label=owned-local-binary")
            })?;
            if label.is_empty()
                || label.len() > 40
                || !label
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_-".contains(&byte))
                || !labels.insert(label)
                || file.contains("://")
            {
                return Err(LaunchError::usage(
                    "bench variant labels must be unique [a-z0-9_-]{1,40}; remote targets are unsupported",
                ));
            }
            Ok((label.to_owned(), regular_file(Path::new(file), "bench_binary_missing")?))
        })
        .collect()
}

fn regular_file(path: &Path, kind: &'static str) -> Result<PathBuf, LaunchError> {
    if !std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        return Err(LaunchError::runtime(
            kind,
            "bench requires an existing regular local harness and compiled fixture binaries",
        ));
    }
    path.canonicalize()
        .map_err(|_| LaunchError::runtime(kind, "could not resolve a bench input file"))
}

fn arguments(args: &BenchArgs, variants: &[(String, PathBuf)]) -> Vec<OsString> {
    let mut command = vec![
        OsString::from("-u"),
        args.harness.as_os_str().to_owned(),
        OsString::from(args.mode.name()),
        OsString::from("--out"),
        args.out.as_os_str().to_owned(),
    ];
    for (label, binary) in variants {
        command.push("--variant".into());
        let mut value = OsString::from(format!("{label}="));
        value.push(binary.as_os_str());
        command.push(value);
    }
    for (name, value) in [
        ("--trials", args.trials.to_string()),
        ("--seconds", args.seconds.to_string()),
        ("--warmup", args.warmup.to_string()),
        ("--concurrency", args.concurrency.to_string()),
        ("--client-workers", args.client_workers.to_string()),
        ("--requests", args.requests.to_string()),
    ] {
        command.push(name.into());
        command.push(value.into());
    }
    if args.quick {
        command.push("--quick".into());
    }
    if args.active {
        command.push("--active".into());
    }
    command
}

fn expected_runs(args: &BenchArgs) -> usize {
    let per_variant = match args.mode {
        Mode::Compare => {
            args.trials as usize
                * if args.quick {
                    1
                } else if args.active {
                    4
                } else {
                    5
                }
        }
        Mode::Allocations => {
            if args.quick {
                1
            } else if args.active {
                4
            } else {
                2
            }
        }
        Mode::Instructions => 1,
    };
    per_variant * args.variant.len()
}

pub(super) async fn run(launch: &Launch) -> Result<u8, LaunchError> {
    let args = match BenchArgs::try_parse_from(&launch.args) {
        Ok(args) => args,
        Err(error) if error.kind() == clap::error::ErrorKind::DisplayHelp => {
            error
                .print()
                .map_err(|_| LaunchError::runtime("stdout_failed", "could not write bench help"))?;
            return Ok(0);
        }
        Err(_) => {
            return Err(LaunchError::usage(
                "invalid bench arguments; use bench --help",
            ))
        }
    };
    if launch.binary.is_some() {
        return Err(LaunchError::usage(
            "bench uses --variant fixture binaries, not --bin",
        ));
    }
    let variants = validate(&args)?;
    let command_args = arguments(&args, &variants);
    let mut report = json!({"report_version":1,"command":"bench","ok":true,"exit_code":0,
        "mode":args.mode.name(),"executed":false,"quick":args.quick,"active":args.active,
        "harness":args.harness,"output":args.out,"supported_platform":"linux",
        "performance_acceptance":"not_implied","expected_runs":expected_runs(&args)});
    if args.plan {
        report["program"] = "python3".into();
        report["arguments"] = json!(command_args
            .iter()
            .map(|value| value.to_string_lossy())
            .collect::<Vec<_>>());
    } else {
        if !cfg!(target_os = "linux") {
            return Err(LaunchError::usage(
                "bench measurement currently requires Linux /proc",
            ));
        }
        if let Some(parent) = args
            .out
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(|_| {
                LaunchError::runtime(
                    "bench_output_failed",
                    "could not create the bench output parent",
                )
            })?;
        }
        // create_dir, rather than create_dir_all, also closes the preflight race
        // with another measurement claiming the same result directory.
        std::fs::create_dir(&args.out).map_err(|_| {
            LaunchError::runtime(
                "bench_output_failed",
                "could not reserve a new bench output directory",
            )
        })?;
        let mut command = Command::new("python3");
        command.args(&command_args);
        let output = process(
            &mut command,
            APP_OUTPUT_LIMIT,
            Some(Duration::from_millis(args.timeout_ms)),
            &mut Shutdown::new()?,
            None,
            ChildCleanup::Harness,
        )
        .await
        .map_err(|error| error.phase("bench"))?;
        if !output.status.success() {
            return Err(LaunchError::runtime(
                "bench_failed",
                "benchmark harness failed; retained partial files are not completed measurement evidence",
            ).phase("bench"));
        }
        let result_path = args.out.join(args.mode.report());
        let file = std::fs::File::open(&result_path).map_err(|_| {
            LaunchError::runtime(
                "bench_report_missing",
                "benchmark harness produced no measurement report",
            )
        })?;
        let mut bytes = Vec::new();
        file.take(APP_OUTPUT_LIMIT as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| {
                LaunchError::runtime(
                    "bench_report_invalid",
                    "could not read benchmark measurements",
                )
            })?;
        let measurement: Value = if bytes.len() <= APP_OUTPUT_LIMIT {
            serde_json::from_slice(&bytes).ok()
        } else {
            None
        }
        .ok_or_else(|| {
            LaunchError::runtime(
                "bench_report_invalid",
                "benchmark report is oversized or invalid JSON",
            )
        })?;
        if measurement["schema_version"] != 2
            || measurement["runs"]
                .as_array()
                .is_none_or(|runs| runs.len() != expected_runs(&args))
        {
            return Err(LaunchError::runtime(
                "bench_report_incomplete",
                "benchmark report is incomplete or has an unsupported schema",
            ));
        }
        report["executed"] = true.into();
        report["measurement_schema_version"] = 2.into();
        report["measurement_report"] = json!(result_path);
        report["summary"] = json!(args.out.join("summary.md"));
        report["runs"] = expected_runs(&args).into();
        if !args.json {
            std::io::stdout().write_all(&output.stdout).map_err(|_| {
                LaunchError::runtime("stdout_failed", "could not write the benchmark summary")
            })?;
        }
    }
    if args.json || args.plan {
        println!("{report}");
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(extra: &[&str]) -> BenchArgs {
        let mut args = vec!["bench", "--variant", "head=fixture", "--out", "new-output"];
        args.extend_from_slice(extra);
        BenchArgs::try_parse_from(args).unwrap()
    }

    #[test]
    fn plans_keep_bounded_native_harness_options_and_do_not_add_remote_targets() {
        let args = parse(&["--quick", "--active", "--trials", "1", "--seconds", "0.1"]);
        let forwarded = arguments(&args, &[("head".into(), PathBuf::from("space in/path"))]);
        assert!(forwarded.contains(&OsString::from("head=space in/path")));
        assert!(forwarded.contains(&OsString::from("--quick")));
        assert!(forwarded.contains(&OsString::from("--active")));
        assert_eq!(expected_runs(&args), 1);
        assert_eq!(expected_runs(&parse(&[])), 45);
        assert_eq!(
            expected_runs(&parse(&["--mode", "allocations", "--active"])),
            4
        );
        assert_eq!(expected_runs(&parse(&["--mode", "instructions"])), 1);
    }

    #[test]
    fn invalid_bounds_are_rejected_before_input_files_are_opened() {
        for extra in [
            vec!["--seconds", "NaN"],
            vec!["--warmup", "11"],
            vec!["--concurrency", "1", "--client-workers", "2"],
        ] {
            assert_eq!(validate(&parse(&extra)).unwrap_err().code, 2);
        }
        assert!(BenchArgs::try_parse_from([
            "bench",
            "--variant",
            "x=path",
            "--out",
            "out",
            "--trials",
            "0"
        ])
        .is_err());
    }
}
