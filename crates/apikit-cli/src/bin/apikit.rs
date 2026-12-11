#![forbid(unsafe_code)]
//! Cargo launcher, conservative incremental watch and existing-harness benchmarks.
mod launcher;

fn main() -> std::process::ExitCode {
    launcher::main()
}
