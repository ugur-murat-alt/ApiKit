#![forbid(unsafe_code)]
//! Cargo launcher and bounded full-suite watch mode.
mod launcher;

fn main() -> std::process::ExitCode {
    launcher::main()
}
