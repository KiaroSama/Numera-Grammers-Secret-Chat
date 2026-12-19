#![forbid(unsafe_code)]

mod cli;
mod common;

fn main() -> std::process::ExitCode {
    cli::run(std::env::args_os().skip(1))
}
