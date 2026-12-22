//! Launching and shutting down the browser process.

use crate::cdp::Connection;
use crate::page::{Page, PageSpec};
use crate::server::ProjectServer;
use crate::{Timeouts, WebError};
use serde_json::json;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How much of the browser's stderr is kept for error messages.
const STDERR_KEEP: usize = 64 * 1024;

static PROFILE_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// How to start the browser.
#[derive(Debug, Clone)]
pub struct ChromeConfig {
    pub path: PathBuf,
    /// Extra command-line flags, appended last (see [`extra_args_from_env`]).
    pub extra_args: Vec<String>,
    /// Without it, host resolution is disabled for everything but loopback.
    pub allow_network: bool,
    /// The project server's address (`127.0.0.1:<port>`, see
    /// [`ProjectServer::address`](crate::ProjectServer::address)). Without
    /// network access it is the only address the browser connects to
    /// directly: everything else goes to it as a proxy, which refuses. This
    /// stops what request interception does not see (prerendering,
    /// speculation rules, preconnects).
    pub proxy: Option<String>,
    pub timeouts: Timeouts,
}

/// The space-separated flags in env `FASTFRAMES_CHROME_ARGS` (for example
/// `--no-sandbox` in containers).
pub fn extra_args_from_env() -> Vec<String> {
    std::env::var("FASTFRAMES_CHROME_ARGS")
        .map(|v| v.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

/// Chrome features turned off. Site isolation of sandboxed frames and of
/// other sites: every frame stays in the page's process (see `Page::open`).
/// One flag holds them all, with the user's own `--disable-features` merged
/// in (a later `--disable-features` would replace an earlier one).
const DISABLED_FEATURES: [&str; 3] = [
    "IsolateSandboxedIframes",
    "site-per-process",
    "IsolateOrigins",
];

/// Flags that `FASTFRAMES_CHROME_ARGS` may never hold: they would open the
/// browser to other local processes (a DevTools port), move its profile out
/// of fastframes' hands, turn site isolation back on (frames the shim and
/// the request rules do not reach) or turn off the same-origin rules.
const REFUSED_ALWAYS: [&str; 12] = [
    "applelanguages",
    "applelocale",
    "remote-debugging-port",
    "remote-debugging-address",
    "remote-debugging-pipe",
    "user-data-dir",
    "site-per-process",
    "isolate-origins",
    "force-enable-site-isolation",
    "disable-web-security",
    "load-extension",
    "remote-allow-origins",
];

/// Flags refused without `--allow-network`: they change how hosts are
/// resolved or which proxy is used, and so could route around the project
/// server. With the network allowed they are the user's choice (a company
/// proxy, say).
const REFUSED_OFFLINE: [&str; 9] = [
    "proxy-server",
    "no-proxy-server",
    "proxy-bypass-list",
    "proxy-pac-url",
    "proxy-auto-detect",
    "host-resolver-rules",
    "host-rules",
    "webrtc-ip-handling-policy",
    "force-webrtc-ip-handling-policy",
];

/// The switch name of a command-line flag (`--Name=v` gives `name`), or
/// `None` for an argument that is not a switch.
fn switch_name(arg: &str) -> Option<String> {
    let rest = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-'))?;
    let name = rest.split('=').next().unwrap_or(rest);
    Some(name.to_ascii_lowercase())
}

/// Refuses user flags that would undo the boundaries html layers rely on
/// (see [`REFUSED_ALWAYS`] and [`REFUSED_OFFLINE`]); `--enable-features`
/// may not turn a feature of [`DISABLED_FEATURES`] back on.
pub fn check_extra_args(cfg: &ChromeConfig) -> Result<(), WebError> {
    for arg in &cfg.extra_args {
        let Some(name) = switch_name(arg) else {
            continue;
        };
        let refused = REFUSED_ALWAYS.contains(&name.as_str())
            || name.starts_with("remote-debugging-")
            || (!cfg.allow_network
                && (REFUSED_OFFLINE.contains(&name.as_str()) || name.starts_with("winhttp-proxy")))
            || (name == "enable-features"
                && arg.split(['=', ',']).skip(1).any(|f| {
                    let f = f.split(['<', ':']).next().unwrap_or(f);
                    DISABLED_FEATURES.iter().any(|d| d.eq_ignore_ascii_case(f))
                }));
        if refused {
            return Err(WebError::Launch(format!(
                "FASTFRAMES_CHROME_ARGS may not contain {arg}: it would undo the limits \
                 html layers run under (network, site isolation or the DevTools pipe)"
            )));
        }
    }
    Ok(())
}

/// The command-line flags for `cfg` with profile directory `profile`.
pub(crate) fn chrome_args(cfg: &ChromeConfig, profile: &Path) -> Vec<String> {
    let headless_shell = cfg
        .path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.contains("headless-shell"));
    let mut args = vec![
        if headless_shell {
            "--headless".to_string()
        } else {
            "--headless=new".to_string()
        },
        "--remote-debugging-pipe".to_string(),
        format!("--user-data-dir={}", profile.display()),
    ];
    for flag in [
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-extensions",
        "--disable-sync",
        "--disable-background-networking",
        "--disable-background-timer-throttling",
        "--disable-renderer-backgrounding",
        "--disable-backgrounding-occluded-windows",
        "--hide-scrollbars",
        "--mute-audio",
        "--force-color-profile=srgb",
        "--lang=en-US",
        "--font-render-hinting=none",
        "--use-angle=swiftshader",
        "--enable-unsafe-swiftshader",
        // Raster and composite on the CPU: SwiftShader's GPU raster drew
        // antialiased edges a level apart from run to run, and the one GPU
        // process compositing several tabs at once did the same. WebGL keeps
        // SwiftShader.
        "--disable-gpu-rasterization",
        "--disable-gpu-compositing",
        // Every frame in the page's own process, where the page's request
        // interception, shim and clock reach it (see `Page::open`).
        "--disable-site-isolation-trials",
    ] {
        args.push(flag.to_string());
    }
    let mut disabled: Vec<String> = DISABLED_FEATURES.iter().map(|f| f.to_string()).collect();
    for arg in &cfg.extra_args {
        if switch_name(arg).as_deref() == Some("disable-features") {
            if let Some((_, list)) = arg.split_once('=') {
                disabled.extend(
                    list.split(',')
                        .filter(|f| !f.is_empty())
                        .map(str::to_string),
                );
            }
        }
    }
    args.push(format!("--disable-features={}", disabled.join(",")));
    if !cfg.allow_network {
        args.push("--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1".to_string());
        // WebRTC sends UDP straight to IP addresses, past the resolver and
        // the proxy: only proxied (TCP) connections, which the project
        // server refuses.
        args.push("--webrtc-ip-handling-policy=disable_non_proxied_udp".to_string());
        if let Some(addr) = &cfg.proxy {
            args.push(format!("--proxy-server=http://{addr}"));
            // Loopback is direct by default; `<-loopback>` (which must come
            // first) takes that back, so only the server itself is.
            args.push(format!("--proxy-bypass-list=<-loopback>;{addr}"));
        }
    }
    args.extend(
        cfg.extra_args
            .iter()
            .filter(|a| switch_name(a).as_deref() != Some("disable-features"))
            .cloned(),
    );
    // On macOS Chrome ignores `--lang` and takes its interface language from
    // the system's preferred languages; this pair overrides them for this
    // process (the last pair given wins over a wrapper's). Chrome also reads
    // `(en-US)` as a page to open in its first tab, which is never used:
    // only one such argument may be given in headless mode.
    if cfg!(target_os = "macos") {
        args.push("-AppleLanguages".to_string());
        args.push("(en-US)".to_string());
    }
    args
}

/// A running browser. Shutting it down (by [`Browser::close`] or by dropping
/// it) asks it to close, waits for the close timeout, then kills its whole
/// process group and removes its temporary profile.
pub struct Browser {
    conn: Arc<Connection>,
    product: String,
    timeouts: Timeouts,
    inner: Mutex<Option<Process>>,
}

struct Process {
    child: Child,
    pid: u32,
    profile: PathBuf,
    stderr: Arc<Mutex<VecDeque<u8>>>,
    stderr_thread: Option<JoinHandle<()>>,
}

impl Browser {
    /// Start the browser, wait for it to answer `Browser.getVersion` and
    /// turn downloads off.
    pub fn launch(cfg: &ChromeConfig) -> Result<Browser, WebError> {
        launch_impl(cfg)
    }

    /// The browser's product string, e.g. `HeadlessChrome/131.0.6778.85`.
    pub fn product(&self) -> &str {
        &self.product
    }

    /// The browser's process id, which is also its process group id.
    pub fn pid(&self) -> Option<u32> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|p| p.pid)
    }

    pub(crate) fn timeouts(&self) -> Timeouts {
        self.timeouts
    }

    pub(crate) fn connection(&self) -> &Arc<Connection> {
        &self.conn
    }

    /// Open a new tab for `spec`, served by `server`, and start loading it.
    pub fn open(&self, spec: &PageSpec, server: &ProjectServer) -> Result<Page, WebError> {
        Page::open(self, spec, server)
    }

    /// Shut the browser down.
    pub fn close(self) -> Result<(), WebError> {
        self.shutdown()
    }

    fn shutdown(&self) -> Result<(), WebError> {
        let Some(process) = self.inner.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return Ok(());
        };
        shutdown_process(process, &self.conn, self.timeouts.close, true).map(|_| ())
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

/// Graceful close (when `graceful`), wait up to `close`, kill the group,
/// reap, remove the profile. Returns the stderr tail.
fn shutdown_process(
    mut p: Process,
    conn: &Connection,
    close: Duration,
    graceful: bool,
) -> Result<String, WebError> {
    let started = Instant::now();
    // A browser that stopped reading would never see the close command.
    let writable = !conn.write_stalled(Duration::from_millis(50));
    if graceful && writable && conn.closed().is_none() {
        let _ = conn.call("Browser.close", json!({}), None, "close", close);
    }
    // Wait for the DevTools pipe to close (every process holding it has
    // exited) without reaping the browser: until `wait()` below, its pid and
    // so its process-group id cannot be reused, which makes the group kill
    // safe even when the group is already empty.
    while started.elapsed() < close && conn.closed().is_none() {
        std::thread::sleep(Duration::from_millis(10));
    }
    // Kill whatever is left of the group (helpers included), then reap.
    kill_group(p.pid);
    let _ = p.child.kill();
    let wait_result = p.child.wait();
    if let Some(h) = p.stderr_thread.take() {
        // The group is dead, so stderr normally reaches EOF at once; a
        // process that left the group could keep it open, so wait briefly
        // and otherwise leave the thread to finish on its own.
        let until = Instant::now() + Duration::from_millis(500);
        while !h.is_finished() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        if h.is_finished() {
            let _ = h.join();
        }
    }
    // Helpers of the killed group may still be exiting (and writing to the
    // profile) on a busy machine: wait for the group to be gone, then remove
    // the profile, again if something was still being written into it.
    wait_group_gone(p.pid, PROFILE_WAIT);
    remove_profile(&p.profile, PROFILE_WAIT);
    let tail = stderr_tail(&p.stderr);
    wait_result.map_err(WebError::Io)?;
    Ok(tail)
}

/// How long the end of a browser may take to remove its profile.
const PROFILE_WAIT: Duration = Duration::from_secs(10);

/// Waits up to `limit` until no process of the killed group `pgid` is left.
#[cfg(unix)]
fn wait_group_gone(pgid: u32, limit: Duration) {
    let started = Instant::now();
    while started.elapsed() < limit {
        let alive = i32::try_from(pgid)
            .is_ok_and(|g| nix::sys::signal::killpg(nix::unistd::Pid::from_raw(g), None).is_ok());
        if !alive {
            return;
        }
        // Only probed: the group was killed before the browser was reaped;
        // after that its id could belong to someone else once it is empty.
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(not(unix))]
fn wait_group_gone(_pgid: u32, _limit: Duration) {}

/// Removes `dir`, retrying for up to `limit` while it keeps coming back
/// non-empty (a process that was still writing into it).
fn remove_profile(dir: &Path, limit: Duration) {
    let started = Instant::now();
    loop {
        let _ = std::fs::remove_dir_all(dir);
        if !dir.exists() || started.elapsed() >= limit {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
fn kill_group(pgid: u32) {
    // Group 0 or 1 would be this process's own group or every process.
    if let Ok(g) = i32::try_from(pgid) {
        if g > 1 {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(g),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
    }
}

#[cfg(not(unix))]
fn kill_group(_pgid: u32) {}

fn stderr_tail(buf: &Mutex<VecDeque<u8>>) -> String {
    let b = buf.lock().unwrap_or_else(|e| e.into_inner());
    let bytes: Vec<u8> = b.iter().copied().collect();
    let text = String::from_utf8_lossy(&bytes);
    let text = text.trim();
    // Keep the last few lines; the full 64 KiB is kept only for diagnosis.
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(20);
    lines[start..].join("\n")
}

fn with_stderr(msg: String, tail: &str) -> String {
    if tail.is_empty() {
        msg
    } else {
        format!("{msg}; browser stderr:\n{tail}")
    }
}

/// A fresh, private (0700) profile directory under the temp dir. An existing
/// directory of the same name is never reused: another name is tried.
#[cfg(unix)]
fn create_profile_dir() -> Result<PathBuf, WebError> {
    use std::os::unix::fs::DirBuilderExt;
    let mut last = None;
    for _ in 0..100 {
        let profile = std::env::temp_dir().join(format!(
            "fastframes-chrome-{}-{}",
            std::process::id(),
            PROFILE_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::DirBuilder::new().mode(0o700).create(&profile) {
            Ok(()) => {
                sweep_profiles(&profile);
                return Ok(profile);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => {
                return Err(WebError::Launch(format!(
                    "creating {}: {e}",
                    profile.display()
                )))
            }
        }
    }
    Err(WebError::Launch(format!(
        "could not create a fresh profile directory: {}",
        last.map(|e| e.to_string()).unwrap_or_default()
    )))
}

/// The process id in a profile directory name `fastframes-chrome-<pid>-<n>`
/// (exactly that: digits only), or `None`.
#[cfg(unix)]
fn profile_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("fastframes-chrome-")?;
    let (pid, n) = rest.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(pid) || !digits(n) {
        return None;
    }
    pid.parse().ok()
}

/// Removes the profiles that fastframes processes which no longer run left
/// in the temporary directory (one killed with SIGKILL cannot remove its
/// own): directories next to `own` named exactly like it, owned by the same
/// user, whose process id is not alive. A process id in use again is left
/// alone.
#[cfg(unix)]
fn sweep_profiles(own: &Path) {
    sweep_profiles_with(own, &PS_PROGRAMS)
}

/// Where `ps` is looked for: fixed paths, never `PATH` (a `ps` there need
/// not answer truthfully).
#[cfg(unix)]
const PS_PROGRAMS: [&str; 2] = ["/bin/ps", "/usr/bin/ps"];

/// Whether process `pid` is alive: from `/proc` where there is one (Linux),
/// else from the first of `ps_programs` that exists. `None` when it cannot
/// be told.
#[cfg(unix)]
fn pid_alive(pid: u32, ps_programs: &[&str]) -> Option<bool> {
    if Path::new("/proc/self").exists() {
        return Some(Path::new(&format!("/proc/{pid}")).exists());
    }
    let ps = ps_programs.iter().find(|p| Path::new(p).is_file())?;
    // `ps -p` succeeds for any live process, whoever owns it.
    std::process::Command::new(ps)
        .args(["-p", &pid.to_string(), "-o", "pid="])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .ok()
        .map(|s| s.success())
}

/// [`sweep_profiles`] with `ps` looked for in `ps_programs`. Nothing is
/// removed unless the check finds this very process alive: a check that
/// cannot tell would take every process for dead.
#[cfg(unix)]
fn sweep_profiles_with(own: &Path, ps_programs: &[&str]) {
    use std::os::unix::fs::MetadataExt;
    if pid_alive(std::process::id(), ps_programs) != Some(true) {
        return;
    }
    let (Some(dir), Ok(mine)) = (own.parent(), std::fs::symlink_metadata(own)) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(pid) = profile_pid(&name) else {
            continue;
        };
        let path = e.path();
        let ours = std::fs::symlink_metadata(&path)
            .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink() && m.uid() == mine.uid());
        if !ours || pid == std::process::id() {
            continue;
        }
        if pid_alive(pid, ps_programs) == Some(false) {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

#[cfg(not(unix))]
fn launch_impl(_cfg: &ChromeConfig) -> Result<Browser, WebError> {
    Err(WebError::Unsupported(
        "html layers need a Unix system (macOS or Linux) in this version".into(),
    ))
}

#[cfg(unix)]
fn launch_impl(cfg: &ChromeConfig) -> Result<Browser, WebError> {
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    check_extra_args(cfg)?;
    let profile = create_profile_dir()?;

    // The shell moves our stdin/stdout pipes to fd 3/4, where Chrome expects
    // the DevTools pipe, and replaces itself with the browser.
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c")
        .arg(r#"exec "$0" "$@" 3<&0 4>&1 </dev/null >/dev/null"#)
        .arg(&cfg.path)
        .args(chrome_args(cfg, &profile))
        // The page environment does not follow the machine's (the time zone
        // is also set per page; see `Page::open`).
        .env("TZ", "UTC")
        // Chrome on Linux takes its interface language (the labels of form
        // controls, date formats) from these. `en_US.UTF-8` rather than
        // `C.UTF-8`: where it is not installed, the C library keeps the
        // "C" locale and Chrome falls back to `--lang`, which is en-US too,
        // while "C" itself would make the default locale `en-US-POSIX`.
        .env("LANGUAGE", "en_US")
        .env("LC_ALL", "en_US.UTF-8")
        .env("LANG", "en_US.UTF-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&profile);
            return Err(WebError::Launch(format!("{}: {e}", cfg.path.display())));
        }
    };
    let pid = child.id();
    let stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let mut stderr_pipe = child.stderr.take().expect("piped stderr");
    let stderr = Arc::new(Mutex::new(VecDeque::new()));
    let ring = Arc::clone(&stderr);
    let stderr_thread = std::thread::Builder::new()
        .name("fastframes-chrome-stderr".into())
        .spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match stderr_pipe.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let mut r = ring.lock().unwrap_or_else(|e| e.into_inner());
                        r.extend(&buf[..n]);
                        let excess = r.len().saturating_sub(STDERR_KEEP);
                        r.drain(..excess);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        })
        .ok();
    let conn = Connection::start(Box::new(stdout), Box::new(stdin));
    let process = Process {
        child,
        pid,
        profile,
        stderr,
        stderr_thread,
    };

    // Pages never save files: a download (`<a download>`, a file the
    // browser cannot show) is refused, not written to the user's downloads.
    let answer = conn
        .call(
            "Browser.getVersion",
            json!({}),
            None,
            "start",
            cfg.timeouts.start,
        )
        .and_then(|v| {
            conn.call(
                "Browser.setDownloadBehavior",
                json!({"behavior": "deny", "eventsEnabled": false}),
                None,
                "start",
                cfg.timeouts.start,
            )
            .map(|_| v)
        });
    match answer {
        Ok(v) => {
            let product = v
                .get("product")
                .and_then(|p| p.as_str())
                .unwrap_or("")
                .to_string();
            Ok(Browser {
                conn,
                product,
                timeouts: cfg.timeouts,
                inner: Mutex::new(Some(process)),
            })
        }
        Err(e) => {
            // No graceful close: the browser never answered.
            let tail = shutdown_process(process, &conn, Duration::ZERO, false).unwrap_or_default();
            Err(match e {
                WebError::BrowserExited(m) => WebError::BrowserExited(with_stderr(m, &tail)),
                WebError::Protocol(m) => WebError::Launch(with_stderr(m, &tail)),
                other => other,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Killing the browser's process group reaches that group only (procps
    /// 4.0.2's `kill -KILL -<pgid>`, on Debian 12, also signalled every
    /// process of the user).
    #[cfg(unix)]
    #[test]
    fn killing_a_group_leaves_other_processes_alone() {
        use std::os::unix::process::CommandExt;
        let mut grouped = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let mut other = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        kill_group(grouped.id());
        let status = grouped.wait().unwrap();
        assert!(!status.success(), "{status:?}");
        std::thread::sleep(Duration::from_millis(200));
        let left = other.try_wait().unwrap();
        let _ = other.kill();
        let _ = other.wait();
        assert!(
            left.is_none(),
            "a process outside the group was killed: {left:?}"
        );
    }

    fn cfg(allow_network: bool) -> ChromeConfig {
        ChromeConfig {
            path: PathBuf::from("/bin/chrome"),
            extra_args: vec!["--extra".into()],
            allow_network,
            proxy: Some("127.0.0.1:4000".into()),
            timeouts: Timeouts::scaled(1.0),
        }
    }

    #[test]
    fn pages_are_rastered_on_the_cpu() {
        let args = chrome_args(&cfg(false), Path::new("/tmp/p"));
        for flag in ["--disable-gpu-rasterization", "--disable-gpu-compositing"] {
            assert!(args.iter().any(|a| a == flag), "{flag}: {args:?}");
        }
    }

    #[test]
    fn extra_flags_cannot_undo_the_boundaries() {
        let refused = |flags: &[&str], allow_network: bool| {
            let mut c = cfg(allow_network);
            c.extra_args = flags.iter().map(|f| f.to_string()).collect();
            check_extra_args(&c).is_err()
        };
        // Always: the DevTools endpoint, the profile and the isolation.
        for f in [
            "--remote-debugging-port=9222",
            "--remote-debugging-address=0.0.0.0",
            "--remote-debugging-pipe",
            "--user-data-dir=/tmp/x",
            "--site-per-process",
            "--isolate-origins=https://a.test",
            "--enable-features=Foo,site-per-process",
            "--enable-features=IsolateSandboxedIframes",
            "--force-enable-site-isolation",
            "--disable-web-security",
            "--load-extension=/tmp/ext",
            "--proxy-server=http://1.2.3.4:80",
            "-AppleLanguages",
            "-AppleLocale",
        ] {
            assert!(refused(&[f], false), "{f} with the network off");
        }
        for f in [
            "--remote-debugging-port=9222",
            "--user-data-dir=/tmp/x",
            "--site-per-process",
            "--enable-features=IsolateOrigins",
            "--disable-web-security",
        ] {
            assert!(refused(&[f], true), "{f} with the network on");
        }
        // Without the network: anything that routes or resolves hosts.
        for f in [
            "--proxy-server=socks5://h:1",
            "--no-proxy-server",
            "--proxy-bypass-list=*",
            "--proxy-pac-url=http://h/p.pac",
            "--proxy-auto-detect",
            "--host-resolver-rules=MAP * 1.2.3.4",
            "--host-rules=MAP * 1.2.3.4",
            "--winhttp-proxy-resolver",
            "--webrtc-ip-handling-policy=default",
        ] {
            assert!(refused(&[f], false), "{f}");
            assert!(
                !refused(&[f], true),
                "{f} is the user's choice with --allow-network"
            );
        }
        // Harmless flags pass; spelling with one dash or a value counts.
        assert!(!refused(
            &["--no-sandbox", "--enable-features=Foo", "--disable-gpu"],
            false
        ));
        assert!(refused(&["-remote-debugging-port=1"], false));
        assert!(refused(&["--remote-debugging-socket-name=x"], true));
        assert!(refused(&["--Remote-Debugging-Port=1"], false));
    }

    #[test]
    fn disabled_features_of_the_user_are_merged_into_ours() {
        let mut c = cfg(false);
        c.extra_args = vec!["--disable-features=Foo,Bar".into(), "--no-sandbox".into()];
        let args = chrome_args(&c, Path::new("/p"));
        let disabled: Vec<&String> = args
            .iter()
            .filter(|a| a.starts_with("--disable-features="))
            .collect();
        assert_eq!(disabled.len(), 1, "{args:?}");
        for f in [
            "IsolateSandboxedIframes",
            "site-per-process",
            "IsolateOrigins",
            "Foo",
            "Bar",
        ] {
            assert!(
                disabled[0].split(['=', ',']).any(|x| x == f),
                "{f}: {args:?}"
            );
        }
        assert!(args.contains(&"--no-sandbox".to_string()));
    }

    /// A `ps` that cannot check process ids (it fails for every one) must
    /// not make every profile look abandoned.
    #[cfg(unix)]
    #[test]
    fn a_ps_that_cannot_check_sweeps_nothing() {
        if Path::new("/proc/self").exists() {
            return; // `ps` is not used where there is `/proc`.
        }
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ff-sweep-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("ps");
        std::fs::write(&fake, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let own = dir.join(format!("fastframes-chrome-{}-0", std::process::id()));
        let other = dir.join("fastframes-chrome-1-0"); // launchd: alive
        let gone = dir.join("fastframes-chrome-999999-0");
        for d in [&own, &other, &gone] {
            std::fs::create_dir_all(d).unwrap();
        }
        sweep_profiles_with(&own, &[fake.to_str().unwrap()]);
        let kept = (other.exists(), gone.exists());
        // The real `ps` sweeps the dead one and keeps the live one.
        sweep_profiles_with(&own, &PS_PROGRAMS);
        let real = (other.exists(), gone.exists());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(kept, (true, true), "a failing ps swept profiles");
        assert_eq!(real, (true, false), "the real ps");
    }

    #[test]
    fn profile_names_are_matched_exactly() {
        assert_eq!(profile_pid("fastframes-chrome-123-0"), Some(123));
        for name in [
            "fastframes-chrome-123",
            "fastframes-chrome-123-",
            "fastframes-chrome-12a-0",
            "fastframes-chrome-123-0-1",
            "fastframes-chrome--0",
            "xfastframes-chrome-1-0",
        ] {
            assert_eq!(profile_pid(name), None, "{name}");
        }
    }

    #[test]
    fn without_network_the_server_is_the_only_direct_address() {
        let args = chrome_args(&cfg(false), Path::new("/tmp/p"));
        assert!(args.contains(&"--proxy-server=http://127.0.0.1:4000".to_string()));
        // `<-loopback>` must come first, or Chrome sends the server's own
        // requests to the proxy too.
        assert!(args.contains(&"--proxy-bypass-list=<-loopback>;127.0.0.1:4000".to_string()));
        assert!(args.contains(&"--extra".to_string()));
        let open = chrome_args(&cfg(true), Path::new("/tmp/p"));
        assert!(!open.iter().any(|a| a.starts_with("--proxy")), "{open:?}");
    }
}
