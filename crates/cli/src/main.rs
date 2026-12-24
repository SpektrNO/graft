//! Graft CLI stub. The OCI runner is not implemented.

use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("-h" | "--help") => {
            println!("graft — userspace OCI runner for unrooted Android");
            println!();
            println!("This binary is a scaffold. The runner is not implemented.");
            println!();
            println!("Usage:");
            println!("  graft --help");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("graft: scaffold only; the OCI runner is not implemented");
            ExitCode::from(1)
        }
    }
}
