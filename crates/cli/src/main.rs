//! Graft CLI.

mod args;
mod detach;
mod run;
mod selftest;
mod spec;
mod sys;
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
        Ok(Invocation::Run(request)) if request.detach => {
            ExitCode::from(detach::start(&request, &run::RunContext::from_process()))
        }
        Ok(Invocation::Run(request)) => {
            if request.debug {
                backend_ptrace::set_debug(true);
            }
            ExitCode::from(run::run(&request, &run::RunContext::from_process()))
        }
        Ok(Invocation::Supervise(request)) => ExitCode::from(detach::supervise(&request)),
        Ok(Invocation::Ps { all }) => ExitCode::from(detach::ps(all)),
        Ok(Invocation::Logs { id, follow }) => ExitCode::from(detach::logs(&id, follow)),
        Ok(Invocation::Stop(id)) => ExitCode::from(detach::stop(&id)),
        Ok(Invocation::Rm(id)) => ExitCode::from(detach::rm(&id)),
        Ok(Invocation::SelftestProbe) => ExitCode::from(selftest::probe()),
        Ok(Invocation::Tui) => ExitCode::from(tui::run(run::RunContext::from_process())),
        Ok(Invocation::TuiAttach(id)) => {
            ExitCode::from(tui::attach(run::RunContext::from_process(), &id))
        }
        Err(err) => {
            eprintln!("graft: {err}");
            eprintln!("{}", args::USAGE_HINT);
            ExitCode::from(run::GRAFT_ERROR)
        }
    }
}
