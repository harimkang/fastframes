//! A minimal DevTools protocol client over `--remote-debugging-pipe`.
//!
//! Messages are JSON objects terminated by a NUL byte in both directions. One
//! writer thread, fed by a queue, writes commands, so a browser that stops
//! reading never blocks a caller past its deadline; one reader thread routes responses by
//! `id` to the waiting caller and events by `sessionId` to per-page queues.
//! When the pipe closes, every waiter fails with `BrowserExited`.

use crate::WebError;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Upper bound on one message (a 4096x4096 screenshot is ~90 MB of base64).
const MAX_MESSAGE: usize = 512 << 20;

/// Splits a byte stream into NUL-terminated messages.
#[derive(Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
}

impl FrameDecoder {
    pub fn new() -> FrameDecoder {
        FrameDecoder::default()
    }

    /// Feed bytes; returns every message completed by them, in order.
    pub fn push(&mut self, data: &[u8]) -> Result<Vec<Vec<u8>>, WebError> {
        let mut out = Vec::new();
        let mut rest = data;
        while let Some(pos) = rest.iter().position(|&b| b == 0) {
            let mut msg = std::mem::take(&mut self.buf);
            msg.extend_from_slice(&rest[..pos]);
            out.push(msg);
            rest = &rest[pos + 1..];
        }
        self.buf.extend_from_slice(rest);
        if self.buf.len() > MAX_MESSAGE {
            return Err(WebError::Protocol(format!(
                "DevTools message larger than {MAX_MESSAGE} bytes"
            )));
        }
        Ok(out)
    }
}

type Reply = Result<Value, WebError>;

struct Routes {
    /// Set once the pipe is closed; new calls fail immediately.
    closed: Option<String>,
    pending: HashMap<u64, Sender<Reply>>,
    sessions: HashMap<String, Sender<Value>>,
    /// Child sessions (workers) whose events go to a page's queue.
    aliases: HashMap<String, String>,
}

/// A DevTools connection shared by the browser and its pages.
pub(crate) struct Connection {
    /// Queue to the writer thread.
    writer: Mutex<Sender<Vec<u8>>>,
    /// When the write in progress started, if one is.
    writing_since: Mutex<Option<Instant>>,
    next_id: AtomicU64,
    routes: Mutex<Routes>,
}

/// A command whose response has not arrived yet.
pub(crate) struct Pending {
    id: u64,
    rx: Receiver<Reply>,
}

impl Connection {
    /// Start the reader thread on `reader` and return the connection.
    pub(crate) fn start(
        reader: Box<dyn Read + Send>,
        writer: Box<dyn Write + Send>,
    ) -> Arc<Connection> {
        let (wtx, wrx) = mpsc::channel::<Vec<u8>>();
        let conn = Arc::new(Connection {
            writer: Mutex::new(wtx),
            writing_since: Mutex::new(None),
            next_id: AtomicU64::new(1),
            routes: Mutex::new(Routes {
                closed: None,
                pending: HashMap::new(),
                sessions: HashMap::new(),
                aliases: HashMap::new(),
            }),
        });
        let weak = Arc::downgrade(&conn);
        std::thread::Builder::new()
            .name("fastframes-cdp-reader".into())
            .spawn(move || read_loop(reader, weak))
            .expect("spawn DevTools reader thread");
        let weak = Arc::downgrade(&conn);
        std::thread::Builder::new()
            .name("fastframes-cdp-writer".into())
            .spawn(move || write_loop(writer, wrx, weak))
            .expect("spawn DevTools writer thread");
        conn
    }

    fn routes(&self) -> std::sync::MutexGuard<'_, Routes> {
        self.routes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The reason the pipe closed, if it did.
    pub(crate) fn closed(&self) -> Option<String> {
        self.routes().closed.clone()
    }

    /// Register a queue for the events of `session`.
    pub(crate) fn subscribe(&self, session: &str) -> Receiver<Value> {
        let (tx, rx) = mpsc::channel();
        let mut r = self.routes();
        if r.closed.is_none() {
            r.sessions.insert(session.to_string(), tx);
        }
        rx
    }

    pub(crate) fn unsubscribe(&self, session: &str) {
        let mut r = self.routes();
        r.sessions.remove(session);
        let children: Vec<String> = r
            .aliases
            .iter()
            .filter(|(_, parent)| parent.as_str() == session)
            .map(|(child, _)| child.clone())
            .collect();
        for c in children {
            r.aliases.remove(&c);
            r.sessions.remove(&c);
        }
    }

    /// Deliver the events of `child` (a worker session) to the queue of
    /// `parent`, until `parent` unsubscribes or the child detaches.
    pub(crate) fn alias(&self, child: &str, parent: &str) {
        let mut r = self.routes();
        if let Some(tx) = r.sessions.get(parent).cloned() {
            r.sessions.insert(child.to_string(), tx);
            r.aliases.insert(child.to_string(), parent.to_string());
        }
    }

    /// Stop delivering the events of a child session.
    pub(crate) fn unalias(&self, child: &str) {
        let mut r = self.routes();
        if r.aliases.remove(child).is_some() {
            r.sessions.remove(child);
        }
    }

    /// Send a command; the response is collected with [`Connection::wait`].
    pub(crate) fn send(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<Pending, WebError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        {
            let mut r = self.routes();
            if let Some(why) = &r.closed {
                return Err(WebError::BrowserExited(why.clone()));
            }
            r.pending.insert(id, tx);
        }
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            msg["sessionId"] = Value::String(s.to_string());
        }
        if let Err(e) = self.write(&msg) {
            self.routes().pending.remove(&id);
            return Err(e);
        }
        Ok(Pending { id, rx })
    }

    /// Send a command without waiting for (or keeping) its response.
    pub(crate) fn notify(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<(), WebError> {
        if let Some(why) = self.closed() {
            return Err(WebError::BrowserExited(why));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            msg["sessionId"] = Value::String(s.to_string());
        }
        self.write(&msg)
    }

    /// Queue a message for the writer thread; never blocks on the pipe.
    fn write(&self, msg: &Value) -> Result<(), WebError> {
        let mut bytes = serde_json::to_vec(msg).map_err(|e| WebError::Protocol(e.to_string()))?;
        bytes.push(0);
        let w = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        w.send(bytes).map_err(|_| {
            WebError::BrowserExited(
                self.closed()
                    .unwrap_or_else(|| "the DevTools pipe is closed".into()),
            )
        })
    }

    /// True when one write has been blocked on the pipe for longer than
    /// `limit` (the browser stopped reading).
    pub(crate) fn write_stalled(&self, limit: Duration) -> bool {
        self.writing_since
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|t| t.elapsed() > limit)
    }

    /// Wait for a response until `deadline`. `abort` is polled while waiting
    /// and can end the wait early (a crashed page). On timeout the result is
    /// `Timeout { what, .. }` with `after` = `budget`.
    pub(crate) fn wait(
        &self,
        pending: Pending,
        deadline: Instant,
        what: &'static str,
        budget: Duration,
        abort: &dyn Fn() -> Option<WebError>,
    ) -> Reply {
        loop {
            let now = Instant::now();
            if now >= deadline {
                self.routes().pending.remove(&pending.id);
                return Err(WebError::Timeout {
                    what,
                    after: budget,
                });
            }
            let slice = (deadline - now).min(Duration::from_millis(50));
            match pending.rx.recv_timeout(slice) {
                Ok(reply) => return reply,
                Err(RecvTimeoutError::Timeout) => {
                    if let Some(e) = abort() {
                        self.routes().pending.remove(&pending.id);
                        return Err(e);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(WebError::BrowserExited(
                        self.closed()
                            .unwrap_or_else(|| "the DevTools connection closed".into()),
                    ))
                }
            }
        }
    }

    /// `send` + `wait` with no abort condition.
    pub(crate) fn call(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
        what: &'static str,
        budget: Duration,
    ) -> Reply {
        let deadline = Instant::now() + budget;
        let p = self.send(method, params, session)?;
        self.wait(p, deadline, what, budget, &|| None)
    }

    fn route(&self, msg: Value) {
        if let Some(id) = msg.get("id").and_then(Value::as_u64) {
            let tx = self.routes().pending.remove(&id);
            if let Some(tx) = tx {
                let reply = if let Some(err) = msg.get("error") {
                    let text = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown error");
                    let data = err.get("data").and_then(Value::as_str);
                    Err(WebError::Protocol(match data {
                        Some(d) => format!("{text}: {d}"),
                        None => text.to_string(),
                    }))
                } else {
                    Ok(msg.get("result").cloned().unwrap_or(Value::Null))
                };
                let _ = tx.send(reply);
            }
            return;
        }
        // An event: by its own sessionId, or for browser-level target events
        // by the session they are about.
        let session = msg
            .get("sessionId")
            .and_then(Value::as_str)
            .or_else(|| {
                msg.get("params")
                    .and_then(|p| p.get("sessionId"))
                    .and_then(Value::as_str)
            })
            .map(str::to_string);
        if let Some(s) = session {
            let tx = self.routes().sessions.get(&s).cloned();
            if let Some(tx) = tx {
                let _ = tx.send(msg);
            }
        }
    }

    fn close_all(&self, why: String) {
        let mut r = self.routes();
        if r.closed.is_none() {
            r.closed = Some(why.clone());
        }
        for (_, tx) in r.pending.drain() {
            let _ = tx.send(Err(WebError::BrowserExited(why.clone())));
        }
        // Dropping the senders ends every page's event loop.
        r.sessions.clear();
        r.aliases.clear();
    }
}

fn write_loop(
    mut writer: Box<dyn Write + Send>,
    queue: Receiver<Vec<u8>>,
    conn: std::sync::Weak<Connection>,
) {
    while let Ok(bytes) = queue.recv() {
        if let Some(c) = conn.upgrade() {
            *c.writing_since.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        }
        let result = writer.write_all(&bytes).and_then(|_| writer.flush());
        let Some(c) = conn.upgrade() else { return };
        *c.writing_since.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if let Err(e) = result {
            c.close_all(format!("writing to the DevTools pipe: {e}"));
            return;
        }
    }
}

fn read_loop(mut reader: Box<dyn Read + Send>, conn: std::sync::Weak<Connection>) {
    let mut dec = FrameDecoder::new();
    let mut buf = vec![0u8; 64 * 1024];
    let why = loop {
        match reader.read(&mut buf) {
            Ok(0) => break "the browser closed the DevTools pipe".to_string(),
            Ok(n) => {
                let msgs = match dec.push(&buf[..n]) {
                    Ok(m) => m,
                    Err(e) => break e.to_string(),
                };
                let Some(c) = conn.upgrade() else { return };
                for m in msgs {
                    match serde_json::from_slice::<Value>(&m) {
                        Ok(v) => c.route(v),
                        Err(e) => {
                            // A malformed message cannot be routed; treat the
                            // connection as broken rather than guess.
                            c.close_all(format!("malformed DevTools message: {e}"));
                            return;
                        }
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => break format!("reading the DevTools pipe: {e}"),
        }
    };
    if let Some(c) = conn.upgrade() {
        c.close_all(why);
    }
}
