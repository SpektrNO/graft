//! Optional native-tracer diagnostics.
//!
//! The default path stays quiet. `graft --debug` turns the useful
//! `graft-ptrace:` lines on for one process.

use std::sync::atomic::{AtomicBool, Ordering};

static ENABLED: AtomicBool = AtomicBool::new(false);

/// Enable or disable native-tracer diagnostics for this process.
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// True when `--debug` has enabled native-tracer diagnostics.
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Print one `graft-ptrace:` line when diagnostics are enabled.
pub fn log(args: std::fmt::Arguments<'_>) {
    if enabled() {
        eprintln!("graft-ptrace: {args}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_stay_off_until_enabled() {
        set_enabled(false);
        assert!(!enabled());
        set_enabled(true);
        assert!(enabled());
        set_enabled(false);
        assert!(!enabled());
    }
}
