//! Launch failures with fake browsers: a program that exits at once and one
//! that never answers. Unix only (html layers are unsupported on Windows).
#![cfg(unix)]

mod common;

use common::{fixtures, TempDir};
use fastframes_web::{Browser, ChromeConfig, Timeouts, WebError};
use std::path::Path;
use std::time::{Duration, Instant};

fn config(script: &Path, extra: Vec<String>) -> ChromeConfig {
    ChromeConfig {
        path: script.to_path_buf(),
        extra_args: extra,
        allow_network: false,
        timeouts: Timeouts::scaled(0.05),
    }
}

/// Copy a fixture script into a temp dir and make it executable (the checked-in
/// file may lose its mode bit).
fn script(t: &TempDir, name: &str) -> std::path::PathBuf {
    let body = std::fs::read_to_string(fixtures().join(name)).unwrap();
    let path = t.path().join(name);
    common::write_exe(&path, &body);
    path
}

#[test]
fn exiting_browser_is_browser_exited() {
    let t = TempDir::new("fake-exit");
    let exe = script(&t, "fake-chrome-exit.sh");
    let started = Instant::now();
    let err = Browser::launch(&config(&exe, vec![]))
        .err()
        .expect("launch must fail");
    assert!(
        matches!(err, WebError::BrowserExited(_)),
        "unexpected error {err:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    // stderr of the browser is part of the message.
    assert!(err.to_string().contains("fake chrome giving up"), "{err}");
}

#[test]
fn hanging_browser_times_out_and_leaves_nothing_behind() {
    let t = TempDir::new("fake-hang");
    let exe = script(&t, "fake-chrome-hang.sh");
    let pid_file = t.path().join("pgid");
    let started = Instant::now();
    let err = Browser::launch(&config(
        &exe,
        vec![format!("--fake-pid-file={}", pid_file.display())],
    ))
    .err()
    .expect("launch must fail");
    match err {
        WebError::Timeout { what, .. } => assert_eq!(what, "start"),
        other => panic!("unexpected error {other:?}"),
    }
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    let pgid: u32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        common::wait_group_gone(pgid, 1.0),
        "process group {pgid} still has members"
    );
}

#[test]
fn no_profile_dirs_are_left_behind() {
    let t = TempDir::new("fake-profile");
    let exe = script(&t, "fake-chrome-hang.sh");
    let pid_file = t.path().join("pgid");
    let profile_file = t.path().join("profile");
    let _ = Browser::launch(&config(
        &exe,
        vec![
            format!("--fake-pid-file={}", pid_file.display()),
            format!("--fake-profile-file={}", profile_file.display()),
        ],
    ));
    let profile = std::fs::read_to_string(&profile_file).unwrap();
    let profile = profile.trim();
    assert!(profile.contains("fastframes-chrome-"), "{profile}");
    assert!(
        !Path::new(profile).exists(),
        "profile dir {profile} left behind"
    );
}

#[test]
fn missing_program_is_a_launch_error() {
    let t = TempDir::new("fake-missing");
    let err = Browser::launch(&config(&t.path().join("does-not-exist"), vec![]))
        .err()
        .expect("launch must fail");
    assert!(
        matches!(err, WebError::BrowserExited(_) | WebError::Launch(_)),
        "unexpected error {err:?}"
    );
}
