//! Graft CLI stub. The OCI runner is not implemented.

mod spec;

use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    let mut backend = "proot";
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("graft — userspace OCI runner for unrooted Android");
                println!();
                println!("This binary is a scaffold. The runner is not implemented.");
                println!();
                println!("Usage:");
                println!("  graft --help");
                return ExitCode::SUCCESS;
            }
            "-b" | "--backend" => {
                i += 1;
                let Some(name) = args.get(i) else {
                    eprintln!("graft: backend name is required");
                    return ExitCode::from(1);
                };
                match name.as_str() {
                    "proot" | "native" => {
                        backend = name.as_str();
                    }
                    other => {
                        eprintln!("graft: unknown backend: {}", other);
                        return ExitCode::from(2);
                    }
                }
                i += 1;
            }
            _ => break,
        }
    }

    match args.get(i).map(String::as_str) {
        Some("run") => {
            let rest = &args[i + 1..];
            // rest[0] is the image; parse -e/-w/-v from the rest later
            println!("backend={backend} run {rest:?}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("graft: unknown command: {}", args[i]);
            return ExitCode::from(2);
        }
    }
}
