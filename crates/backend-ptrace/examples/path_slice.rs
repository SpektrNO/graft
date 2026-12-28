//! Manual aarch64 runner for the static path slice.

use std::env;
use std::path::PathBuf;

use backend_ptrace::PtraceBackend;
use runtime_api::{RuntimeBackend, RuntimeSpec};

fn main() {
    let mut args = env::args().skip(1);
    let rootfs = PathBuf::from(args.next().expect("rootfs"));
    let guest = args.next().unwrap_or_else(|| "/bin/guest".into());
    let spec = RuntimeSpec {
        rootfs,
        entrypoint_argv: vec![guest],
        env: vec![("PATH".into(), "/bin".into())],
        cwd: "/".into(),
        binds: Vec::new(),
        fake_root: false,
        meta_db: None,
    };
    match PtraceBackend.exec(&spec) {
        Ok(status) => std::process::exit(status),
        Err(err) => {
            eprintln!("path_slice: {err}");
            std::process::exit(125);
        }
    }
}
