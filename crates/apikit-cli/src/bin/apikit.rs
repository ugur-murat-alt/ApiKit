#![forbid(unsafe_code)]
//! Cargo launcher. No network server or reflection trick is required to access
//! the app's router: the app explicitly embeds apikit_cli::run.
use std::{
    ffi::OsString,
    process::{Command, ExitCode},
};

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).peekable();
    let mut binary: Option<OsString> = None;
    if args.peek().is_some_and(|arg| arg == "--bin") {
        args.next();
        binary = args.next();
        if binary.is_none() {
            eprintln!("--bin requires an application binary name");
            return ExitCode::from(2);
        }
    }
    if args.peek().is_none()
        || (binary.is_none()
            && args
                .peek()
                .is_some_and(|arg| arg == "--help" || arg == "-h"))
    {
        println!("apikit [--bin APP] <command> [args]\nCommands: serve, routes, check, doctor, health, openapi, call, trace, test\nRequires an application embedding apikit_cli::run.\nExample: apikit --bin quickstart test --all --json");
        return ExitCode::SUCCESS;
    }
    let mut cargo = Command::new("cargo");
    cargo.args(["run", "--quiet"]);
    if let Some(binary) = binary {
        cargo.arg("--bin").arg(binary);
    }
    cargo.arg("--").args(args);
    match cargo.status() {
        Ok(status) => ExitCode::from(
            status
                .code()
                .and_then(|c| u8::try_from(c).ok())
                .unwrap_or(3),
        ),
        Err(_) => {
            eprintln!("could not start cargo; install Rust and run from the app workspace");
            ExitCode::from(3)
        }
    }
}
