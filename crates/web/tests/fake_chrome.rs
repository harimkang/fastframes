//! Launch failures with fake browsers: a program that exits at once and one
//! that never answers. Unix only (html layers are unsupported on Windows).
#![cfg(unix)]

mod common;

use common::{fixtures, TempDir};
use fastframes_web::{
    Browser, ChromeConfig, NetworkPolicy, PageSpec, ProjectServer, SeekMode, Timeouts, WebError,
};
use std::path::Path;
use std::time::{Duration, Instant};

/// The default start limit: what the bounds below compare with, since the
/// tests run with limits scaled to 0.05.
const UNSCALED_START: Duration = Duration::from_secs(20);

fn config(script: &Path, extra: Vec<String>) -> ChromeConfig {
    ChromeConfig {
        path: script.to_path_buf(),
        extra_args: extra,
        allow_network: false,
        proxy: None,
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
    // A start limit no test run reaches: the exit must be noticed as such
    // (the closed pipe), not by waiting the limit out, which would be a
    // timeout error. No wall-clock bound, so machine load cannot fail it.
    let mut cfg = config(&exe, vec![]);
    cfg.timeouts.start = Duration::from_secs(3600);
    let err = Browser::launch(&cfg).err().expect("launch must fail");
    assert!(
        matches!(err, WebError::BrowserExited(_)),
        "unexpected error {err:?}"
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
    // The scaled start limit (1 s) ended it, not the default (20 s); the
    // bound is that default, so a busy machine cannot fail it.
    assert!(
        started.elapsed() < UNSCALED_START,
        "{:?}",
        started.elapsed()
    );
    let pgid: u32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        common::wait_group_gone(pgid, 20.0),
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
    let recorded = std::fs::read_to_string(&profile_file).unwrap();
    let mut lines = recorded.lines();
    let profile = lines.next().unwrap().trim();
    // Private to the user while it existed.
    assert_eq!(lines.next().unwrap().trim(), "drwx------", "profile mode");
    assert!(profile.contains("fastframes-chrome-"), "{profile}");
    assert!(
        !Path::new(profile).exists(),
        "profile dir {profile} left behind"
    );
}

/// Profiles of browsers whose fastframes process died without removing them
/// (killed with SIGKILL) are removed by the next launch; others are kept.
#[test]
fn stale_profiles_of_dead_processes_are_swept() {
    let t = TempDir::new("fake-sweep");
    let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
    let dead = child.id();
    child.wait().unwrap();
    let tmp = std::env::temp_dir();
    let stale = tmp.join(format!("fastframes-chrome-{dead}-0"));
    let live = tmp.join(format!("fastframes-chrome-{}-987654", std::process::id()));
    let other = tmp.join(format!("fastframes-chrome-{dead}-x"));
    for d in [&stale, &live, &other] {
        std::fs::create_dir_all(d.join("Default")).unwrap();
        std::fs::write(d.join("Default/Preferences"), "{}").unwrap();
    }
    let _ = Browser::launch(&config(&t.path().join("does-not-exist"), vec![]));
    let (stale_left, live_left, other_left) = (stale.exists(), live.exists(), other.exists());
    let _ = std::fs::remove_dir_all(&live);
    let _ = std::fs::remove_dir_all(&other);
    let _ = std::fs::remove_dir_all(&stale);
    assert!(!stale_left, "the profile of a dead process was kept");
    assert!(live_left, "the profile of a live process was removed");
    assert!(other_left, "a directory of another name was removed");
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

/// Not a test on its own: when `FF_FAKE_BROWSER` is set (by the wrapper
/// script of `stalled_browser_cannot_block_open_or_drop`), this test binary
/// plays a browser on the DevTools pipe (fd 3 in, fd 4 out). It answers the
/// launch and tab commands, then stops reading in the middle of the large
/// shim message and sleeps forever.
#[test]
fn fake_browser_entry() {
    use std::io::{Read, Write};
    if std::env::var_os("FF_FAKE_BROWSER").is_none() {
        return;
    }
    let mut input = std::fs::File::open("/dev/fd/3").unwrap();
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/fd/4")
        .unwrap();
    let mut dec = fastframes_web::cdp::FrameDecoder::new();
    let mut buf = vec![0u8; 4096];
    loop {
        let n = input.read(&mut buf).unwrap();
        if n == 0 {
            return;
        }
        if buf[..n].windows(19).any(|w| w == b"addScriptToEvaluate") {
            // Stop reading mid-message.
            loop {
                std::thread::sleep(Duration::from_secs(3600));
            }
        }
        for msg in dec.push(&buf[..n]).unwrap() {
            let v: serde_json::Value = serde_json::from_slice(&msg).unwrap();
            let result = match v["method"].as_str().unwrap_or("") {
                "Browser.getVersion" => serde_json::json!({"product": "Fake/1"}),
                "Target.createTarget" => serde_json::json!({"targetId": "T"}),
                "Target.attachToTarget" => serde_json::json!({"sessionId": "S"}),
                _ => serde_json::json!({}),
            };
            let mut out =
                serde_json::to_vec(&serde_json::json!({"id": v["id"], "result": result})).unwrap();
            out.push(0);
            output.write_all(&out).unwrap();
        }
    }
}

#[test]
fn stalled_browser_cannot_block_open_or_drop() {
    let t = TempDir::new("fake-stall");
    let exe = std::env::current_exe().unwrap();
    let wrapper = t.path().join("stall-chrome.sh");
    common::write_exe(
        &wrapper,
        &format!(
            "#!/bin/sh\nFF_FAKE_BROWSER=1 exec '{}' fake_browser_entry --exact --nocapture --test-threads=1\n",
            exe.display()
        ),
    );
    let browser = Browser::launch(&config(&wrapper, vec![])).expect("the fake answers launch");
    assert_eq!(browser.product(), "Fake/1");
    let pgid = browser.pid().unwrap();
    let doc = t.path().join("doc");
    common::write(&doc.join("p.html"), b"<p>");
    let server = ProjectServer::start(&doc).unwrap();
    let spec = PageSpec {
        entry: "p.html".into(),
        viewport: [10, 10],
        transparent: false,
        // A 1 MiB shim message: far more than the pipe buffer holds.
        vars: serde_json::json!({"big": "x".repeat(1 << 20)}),
        seek: SeekMode::Auto,
        network: NetworkPolicy::default(),
        video: fastframes_web::VideoMode::Element,
    };
    let started = Instant::now();
    let err = browser.open(&spec, &server).err().expect("open must fail");
    assert!(
        matches!(err, WebError::Timeout { .. }),
        "unexpected error {err:?}"
    );
    // The start limit is 1 s at scale 0.05; the bound is the default one
    // (20 s), so only waiting that out (or a hang) fails it.
    assert!(
        started.elapsed() < UNSCALED_START,
        "{:?}",
        started.elapsed()
    );
    let started = Instant::now();
    drop(browser);
    // Likewise: the close limit is 0.1 s; only a hang takes this long.
    assert!(
        started.elapsed() < UNSCALED_START,
        "drop took {:?}",
        started.elapsed()
    );
    assert!(
        common::wait_group_gone(pgid, 20.0),
        "process group {pgid} still has members"
    );
}
