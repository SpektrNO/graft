//! Graft CLI.

mod args;
mod run;
mod spec;
mod tui;

use std::env;
use std::process::ExitCode;

use args::Invocation;

fn main() -> ExitCode {
    match args::parse(env::args_os().skip(1)) {
        Ok(Invocation::Help) => {
            print!("{}", args::HELP);
            ExitCode::SUCCESS
        }
        Ok(Invocation::Run(request)) => {
            ExitCode::from(run::run(&request, &run::RunContext::from_process()))
        }
        Ok(Invocation::Tui) => ExitCode::from(tui::run(run::RunContext::from_process())),
        Err(err) => {
            eprintln!("graft: {err}");
            eprintln!("{}", args::USAGE_HINT);
            ExitCode::from(run::GRAFT_ERROR)
        }
    }
}
