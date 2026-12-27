//! The `graft run` execution sequence.

use std::fmt::Display;
use std::fs;
use std::path::PathBuf;

use backend_proot::ProotBackend;
use oci_core::{
    cached_image, default_store_root, extract, merge_config, parse_bind, prepare_container,
    pull_and_record, remove_container, Error, HostContext, ImageConfig, ImageRef, PullOptions,
    RunOptions, Store,
};
use runtime_api::RuntimeBackend;

use crate::args::RunRequest;
use crate::spec::to_runtime_spec;

/// Exit status for a failure of Graft itself.
pub(crate) const GRAFT_ERROR: u8 = 125;

/// Process facts one run depends on. Building it creates nothing.
pub(crate) struct RunContext {
    /// Kept as a result so a missing store root is reported after validation.
    pub(crate) store_root: Result<PathBuf, String>,
    pub(crate) registry_base_url: Option<String>,
    pub(crate) host: HostContext,
    pub(crate) term: Option<String>,
    pub(crate) backend: ProotBackend,
}

impl RunContext {
    pub(crate) fn from_process() -> Self {
        Self {
            store_root: default_store_root().map_err(text),
            registry_base_url: None,
            host: HostContext::from_process(),
            term: std::env::var("TERM").ok(),
            backend: ProotBackend::default(),
        }
    }
}

/// Validate and run `request`, returning the process exit status.
pub(crate) fn run(request: &RunRequest, context: &RunContext) -> u8 {
    match execute(request, context) {
        Ok(status) => status,
        Err(message) => {
            eprintln!("graft: {message}");
            GRAFT_ERROR
        }
    }
}

fn text(err: impl Display) -> String {
    err.to_string()
}

fn execute(request: &RunRequest, context: &RunContext) -> Result<u8, String> {
    let mut options = validate(request).map_err(text)?;
    context.backend.check_host()?;

    let store_root = context.store_root.clone()?;
    let store = Store::open(&store_root).map_err(text)?;

    let cached = if request.pull {
        None
    } else {
        cached_image(&store, &request.image).map_err(text)?
    };
    let pulled = match cached {
        Some(pulled) => pulled,
        None => {
            eprintln!("graft: pulling {}", request.image);
            let pull_options = PullOptions {
                store_root,
                registry_base_url: context.registry_base_url.clone(),
            };
            pull_and_record(&request.image, &pull_options).map_err(text)?
        }
    };
    let image = extract(&store, &pulled.manifest_digest, &pulled.layers).map_err(text)?;

    if let Some(term) = context.term.as_deref().filter(|term| !term.is_empty()) {
        options.env.insert(0, format!("TERM={term}"));
    }
    let container = prepare_container(&store, &image, &options, &context.host).map_err(text)?;
    let spec = to_runtime_spec(container.clone());

    let result = RuntimeBackend::exec(&context.backend, &spec);
    if let Err(err) = remove_container(&store, &container) {
        eprintln!("graft: warning: {err}");
    }
    exit_status(result?)
}

fn exit_status(code: i32) -> Result<u8, String> {
    u8::try_from(code).map_err(|_| format!("backend returned an invalid exit status {code}"))
}

/// Check the request before any work and return its complete options.
fn validate(request: &RunRequest) -> Result<RunOptions, Error> {
    ImageRef::parse(&request.image)?;
    let placeholder = ImageConfig {
        cmd: vec!["graft".to_string()],
        ..ImageConfig::default()
    };
    let mut options = request.options.clone();
    merge_config(
        &placeholder,
        &RunOptions {
            env: options.env.clone(),
            workdir: options.workdir.clone(),
            ..RunOptions::default()
        },
    )?;

    for raw in &request.binds {
        let bind = parse_bind(raw)?;
        let probe = RunOptions {
            workdir: Some(bind.guest.clone()),
            ..RunOptions::default()
        };
        let guest = match merge_config(&placeholder, &probe) {
            Ok(merged) => merged.cwd,
            Err(Error::Config { reason }) => {
                return Err(config(reason.replacen(
                    "working directory",
                    "bind guest",
                    1,
                )))
            }
            Err(err) => return Err(err),
        };
        if guest == "/" {
            return Err(config("bind guest cannot be the guest root `/`".into()));
        }
        let host = std::path::absolute(&bind.host)?;
        if let Err(err) = fs::metadata(&host) {
            return Err(config(format!(
                "bind host {} does not exist: {err}",
                bind.host.display()
            )));
        }
        options.binds.push(bind);
    }
    Ok(options)
}

fn config(reason: String) -> Error {
    Error::Config { reason }
}

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use backend_proot::ProotHost;
    use oci_core::PullResult;

    use super::common::{script_lock, FakeRegistry, Fixture, Image};
    use super::*;
    use crate::args::{parse, Invocation};

    struct Setup {
        fixture: Fixture,
        registry: FakeRegistry,
        context: RunContext,
    }

    impl Setup {
        fn new(image: Image) -> Self {
            let fixture = Fixture::new();
            let proot = fixture.fake_proot(0);
            let registry = FakeRegistry::start(image);
            let context = RunContext {
                store_root: Ok(fixture.store()),
                registry_base_url: Some(registry.base_url.clone()),
                host: HostContext {
                    termux_resolv_conf: None,
                    android_dns: Vec::new(),
                    device_root: PathBuf::from("/"),
                    stdio_ttys: Vec::new(),
                    fallback_dns_env: None,
                },
                term: None,
                backend: ProotBackend::with_host(ProotHost {
                    proot_override: Some(proot),
                    tmpdir: Some(fixture.base.clone()),
                    ..ProotHost::default()
                }),
            };
            Self {
                fixture,
                registry,
                context,
            }
        }

        fn run(&self, args: &[&str]) -> u8 {
            let args = ["run"].iter().chain(args).map(OsString::from);
            match parse(args).unwrap() {
                Invocation::Run(request) => run(&request, &self.context),
                Invocation::Help => panic!("unexpected help"),
            }
        }

        fn store(&self) -> Store {
            Store::open(self.fixture.store()).unwrap()
        }

        fn cached(&self) -> Option<PullResult> {
            cached_image(&self.store(), "alpine").unwrap()
        }
    }

    fn after<'a>(args: &'a [String], flag: &str) -> &'a str {
        let at = args.iter().position(|arg| arg == flag).unwrap();
        &args[at + 1]
    }

    #[test]
    fn first_run_pulls_extracts_and_runs() {
        let _lock = script_lock();
        let image = Image::new();
        let s = Setup::new(image.clone());

        assert_eq!(s.run(&["alpine"]), 0);

        assert!(s.registry.requests() > 0);
        assert_eq!(s.cached().unwrap().manifest_digest, image.digest());
        assert!(s.store().image_rootfs(&image.digest()).is_dir());
        assert!(s
            .fixture
            .recorded()
            .ends_with(&["sh".into(), "-c".into(), "true".into()]));
        assert_eq!(s.fixture.containers(), 0);
    }

    #[test]
    fn later_runs_reuse_until_pull() {
        let _lock = script_lock();
        let s = Setup::new(Image::new());
        assert_eq!(s.run(&["alpine"]), 0);
        let requests = s.registry.requests();

        let next = Image::build("usr/bin/env", r#"{"Cmd":["next"]}"#);
        s.registry.serve(Some(next.clone()));
        assert_eq!(s.run(&["alpine"]), 0);
        assert_eq!(s.run(&["docker.io/library/alpine:latest"]), 0);
        assert_eq!(s.registry.requests(), requests);

        assert_eq!(s.run(&["--pull", "alpine:latest"]), 0);
        assert!(s.registry.requests() > requests);
        assert_eq!(s.cached().unwrap().manifest_digest, next.digest());
        assert_eq!(s.fixture.recorded().last().unwrap(), "next");
    }

    #[test]
    fn missing_records_cause_a_new_pull() {
        let _lock = script_lock();
        let s = Setup::new(Image::new());
        assert_eq!(s.run(&["alpine"]), 0);
        let store = s.store();
        let pulled = s.cached().unwrap();
        let mapping = fs::read_dir(store.refs_dir())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();

        let breaks: [&dyn Fn(); 5] = [
            &|| fs::remove_file(&mapping).unwrap(),
            &|| fs::write(&mapping, "garbage").unwrap(),
            &|| fs::remove_file(store.blob_path(&pulled.manifest_digest)).unwrap(),
            &|| fs::remove_file(store.blob_path(&pulled.config_digest)).unwrap(),
            &|| fs::remove_file(store.blob_path(&pulled.layers[0].digest)).unwrap(),
        ];
        for damage in breaks {
            damage();
            let requests = s.registry.requests();
            assert_eq!(s.run(&["alpine"]), 0);
            assert!(s.registry.requests() > requests);
            assert_eq!(s.cached(), Some(pulled.clone()));
        }

        s.registry.serve(None);
        assert_eq!(s.run(&["--pull", "alpine"]), GRAFT_ERROR);
        assert_eq!(s.cached(), Some(pulled));
        assert_eq!(s.fixture.containers(), 0);
    }

    #[test]
    fn flags_reach_the_backend() {
        let _lock = script_lock();
        let s = Setup::new(Image::new());
        let data = s.fixture.path("data");
        fs::create_dir(&data).unwrap();
        let bind = format!("{}:/data", data.display());

        let status = s.run(&[
            "-w", "/work", "-v", &bind, "-e", "K=V", "alpine", "ls", "-la",
        ]);
        assert_eq!(status, 0);

        let args = s.fixture.recorded();
        assert!(args.contains(&"-0".to_string()));
        let containers = s.fixture.store().join("containers");
        assert!(PathBuf::from(after(&args, "-r")).starts_with(containers));
        assert_eq!(after(&args, "-w"), "/work");
        let binds: Vec<&String> = args
            .windows(2)
            .filter(|pair| pair[0] == "-b")
            .map(|pair| &pair[1])
            .collect();
        assert!(binds.len() > 1);
        assert_eq!(binds.last().unwrap().as_str(), bind);
        assert!(args.contains(&"K=V".to_string()));
        assert!(args.ends_with(&["ls".into(), "-la".into()]));
    }

    #[test]
    fn host_term_is_passed_unless_overridden() {
        let _lock = script_lock();
        let mut s = Setup::new(Image::new());
        let terms = |s: &Setup| -> Vec<String> {
            s.fixture
                .recorded()
                .into_iter()
                .filter(|arg| arg.starts_with("TERM="))
                .collect()
        };

        assert_eq!(s.run(&["alpine"]), 0);
        assert!(terms(&s).is_empty());

        s.context.term = Some(String::new());
        assert_eq!(s.run(&["alpine"]), 0);
        assert!(terms(&s).is_empty());

        s.context.term = Some("xterm".into());
        assert_eq!(s.run(&["alpine"]), 0);
        assert_eq!(terms(&s), ["TERM=xterm"]);

        assert_eq!(s.run(&["-e", "TERM=dumb", "alpine"]), 0);
        assert_eq!(terms(&s), ["TERM=dumb"]);
    }

    #[test]
    fn container_is_removed_after_every_outcome() {
        let _lock = script_lock();
        let s = Setup::new(Image::new());
        for code in [0, 7, 143] {
            s.fixture.fake_proot(code);
            assert_eq!(s.run(&["alpine"]), code);
            assert_eq!(s.fixture.containers(), 0);
            assert_eq!(s.fixture.images(), 1);
        }

        let s = Setup::new(Image::build("usr/bin/other", r#"{"Cmd":["sh"]}"#));
        assert_eq!(s.run(&["alpine"]), GRAFT_ERROR);
        assert!(!s.fixture.was_run());
        assert!(s.fixture.store().join("containers").is_dir());
        assert_eq!(s.fixture.containers(), 0);
        assert_eq!(s.fixture.images(), 1);
    }

    #[test]
    fn setup_errors_leave_no_container() {
        let _lock = script_lock();
        let s = Setup::new(Image::new());
        s.registry.serve(None);
        assert_eq!(s.run(&["alpine"]), GRAFT_ERROR);
        assert_eq!(s.fixture.containers(), 0);

        let s = Setup::new(Image::build("usr/bin/env", "{}"));
        assert_eq!(s.run(&["alpine"]), GRAFT_ERROR);
        assert!(!s.fixture.was_run());
        assert_eq!(s.fixture.containers(), 0);
    }

    #[test]
    fn validation_and_host_checks_precede_the_store() {
        let _lock = script_lock();
        let mut s = Setup::new(Image::new());
        s.context.store_root = Err("no store root".into());
        assert_eq!(s.run(&["alpine"]), GRAFT_ERROR);
        assert_eq!(s.registry.requests(), 0);

        s.context.store_root = Ok(s.fixture.store());
        let missing = format!("{}:/data", s.fixture.path("missing").display());
        let root = format!("{}:/", s.fixture.base.display());
        let cases: [&[&str]; 8] = [
            &["https://example.com/app"],
            &["-e", "NOEQUALS", "alpine"],
            &["-e", "=V", "alpine"],
            &["-w", "relative", "alpine"],
            &["-w", "/..", "alpine"],
            &["-v", "host", "alpine"],
            &["-v", &missing, "alpine"],
            &["-v", &root, "alpine"],
        ];
        for case in cases {
            assert_eq!(s.run(case), GRAFT_ERROR, "{case:?}");
        }

        s.context.backend = ProotBackend::with_host(ProotHost {
            tmpdir: Some(s.fixture.base.clone()),
            ..ProotHost::default()
        });
        assert_eq!(s.run(&["alpine"]), GRAFT_ERROR);
        assert!(!s.fixture.store().exists());
        assert_eq!(s.registry.requests(), 0);
    }

    #[test]
    fn bind_guest_errors_name_the_bind() {
        let request = RunRequest {
            image: "alpine".into(),
            pull: false,
            options: RunOptions::default(),
            binds: vec!["/:/../x".into()],
        };
        let err = validate(&request).unwrap_err().to_string();
        assert!(err.contains("bind guest"), "{err}");
    }

    #[test]
    fn exit_status_must_fit_in_a_byte() {
        assert_eq!(exit_status(0), Ok(0));
        assert_eq!(exit_status(255), Ok(255));
        assert!(exit_status(256).is_err());
        assert!(exit_status(-1).is_err());
    }
}
