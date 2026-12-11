//! Scratch directories for the CLI tests: one per test, never shared.
//!
//! The tests run as parallel threads of one binary (`integration.rs`), so a
//! name from the process id and a clock stamp could be handed to two tests
//! that started within the clock's resolution, and the second `create_dir`
//! failed (`label_dump_cli`, 2026-12-08). A process-wide counter makes each
//! name unique within the run; the process id keeps runs apart. Names start
//! `nanocodec-cli-` under the system temporary directory (`$TMPDIR`), as the
//! project's naming rule asks.
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

/// Create and return a new empty directory named after `what` (the test
/// file's subject). The caller removes it when its test ends.
pub fn unique_dir(what: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "nanocodec-cli-{what}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    // Left by a killed run whose process had the same id.
    let _ = fs::remove_dir_all(&path);
    fs::create_dir(&path).unwrap();
    path
}
