//! A small client of the Chrome DevTools protocol over a pipe (#215): the
//! browser drawing an HTML file ([`crate::html`]) is started with
//! `--remote-debugging-pipe`, reads commands on its fd 3 and writes
//! replies and events on its fd 4, each a JSON message ended by a NUL
//! byte. No port is opened: nothing but kura, which holds the other ends
//! of the two pipes, can reach the browser's DevTools (a page cannot).
//!
//! - [`Cdp::call`] sends a command and waits for its reply, keeping the
//!   events that come meanwhile for [`Cdp::wait_event_until`].
//! - While it waits it answers what the page asks for at once: a request
//!   paused by `Fetch.enable` goes on only when its URL starts with
//!   [`Cdp::allow`] (else it fails, without waiting for the network), and
//!   a dialog (`alert()`, `confirm()`, …) is dismissed.
//! - Every wait ends at [`Cdp::deadline`] ([`io::ErrorKind::TimedOut`]) or
//!   when `cancelled` turns true ([`io::ErrorKind::Interrupted`]), checked
//!   every 20 ms; the browser's process group is killed by its owner then.
//! - Messages are cut out as they come, each byte looked at once; one
//!   longer than [`MAX_MESSAGE`] ends the session.

use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

use serde_json::{json, Value};

/// Longest message read from the browser: a screenshot of 8192x8192 with
/// little to compress (its PNG in base64 is about 4/3 of its bytes).
pub const MAX_MESSAGE: usize = 512 << 20;

/// How often a wait checks the deadline and `cancelled`.
const POLL: Duration = Duration::from_millis(20);

/// Most events kept unclaimed (the oldest go first).
const MAX_EVENTS: usize = 256;

/// The bytes of command `id`: `method` with `params`, sent to the page
/// attached as `session` (none: to the browser).
pub fn encode(id: u64, method: &str, params: &Value, session: Option<&str>) -> Vec<u8> {
    let mut msg = json!({ "id": id, "method": method, "params": params });
    if let Some(session) = session {
        msg["sessionId"] = Value::from(session);
    }
    let mut bytes = msg.to_string().into_bytes();
    bytes.push(0);
    bytes
}

/// What a message from the browser is.
#[derive(Debug, PartialEq)]
pub enum Incoming {
    /// The reply to command `id`: its result, or the browser's error.
    Reply(u64, Result<Value, String>),
    /// An event: its method and params.
    Event(String, Value),
}

/// Tell a message from the browser (taking its parts, not copying them).
/// None for what is neither a reply nor an event.
pub fn decode(mut msg: Value) -> Option<Incoming> {
    if let Some(id) = msg.get("id").and_then(Value::as_u64) {
        let result = match msg.get("error") {
            Some(err) => Err(err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("error")
                .to_string()),
            None => Ok(msg.get_mut("result").map(Value::take).unwrap_or_default()),
        };
        return Some(Incoming::Reply(id, result));
    }
    let method = msg.get("method")?.as_str()?.to_string();
    let params = msg.get_mut("params").map(Value::take).unwrap_or_default();
    Some(Incoming::Event(method, params))
}

/// Cuts the NUL-ended messages out of what is read, a chunk at a time:
/// each byte is looked at once, however long a message is.
pub struct Framer {
    /// The message read so far (no NUL in it).
    part: Vec<u8>,
    max: usize,
}

impl Framer {
    pub fn new(max: usize) -> Self {
        Framer {
            part: Vec::new(),
            max,
        }
    }

    /// The messages `chunk` ends. Errors when one is longer than `max`.
    pub fn push(&mut self, chunk: &[u8]) -> io::Result<Vec<Vec<u8>>> {
        let too_long = || io::Error::other("The browser sent too long a message");
        let mut out = Vec::new();
        let mut rest = chunk;
        while let Some(end) = rest.iter().position(|&b| b == 0) {
            if self.part.len() + end > self.max {
                return Err(too_long());
            }
            self.part.extend_from_slice(&rest[..end]);
            out.push(std::mem::take(&mut self.part));
            rest = &rest[end + 1..];
        }
        if self.part.len() + rest.len() > self.max {
            return Err(too_long());
        }
        self.part.extend_from_slice(rest);
        Ok(out)
    }
}

/// Read messages from `pipe` until it ends, sending each to `tx`; an
/// error ends it (and is sent).
fn read_messages(mut pipe: impl Read, tx: mpsc::Sender<io::Result<Value>>) {
    let mut framer = Framer::new(MAX_MESSAGE);
    let mut chunk = vec![0u8; 1 << 20];
    loop {
        let n = match pipe.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                let _ = tx.send(Err(e));
                return;
            }
        };
        let msgs = match framer.push(&chunk[..n]) {
            Ok(msgs) => msgs,
            Err(e) => {
                let _ = tx.send(Err(e));
                return;
            }
        };
        for msg in msgs {
            let value = serde_json::from_slice(&msg).map_err(io::Error::other);
            if tx.send(value).is_err() {
                return;
            }
        }
    }
}

/// A session with a browser.
pub struct Cdp<'a> {
    out: Box<dyn Write + 'a>,
    incoming: Receiver<io::Result<Value>>,
    next: u64,
    /// The page target commands go to ([`Cdp::attach_page`]).
    session: Option<String>,
    events: VecDeque<(String, Value)>,
    /// When every wait gives up.
    pub deadline: Instant,
    /// Requests paused by `Fetch.enable` go on when their URL starts with
    /// this; others fail at once.
    pub allow: String,
    cancelled: &'a dyn Fn() -> bool,
    /// Named in errors ("Browser took too long").
    what: &'a str,
}

impl<'a> Cdp<'a> {
    /// A session writing commands to `out` and reading from `input` (on a
    /// thread of its own, ending with the pipe).
    pub fn new(
        out: impl Write + 'a,
        input: impl Read + Send + 'static,
        deadline: Instant,
        cancelled: &'a dyn Fn() -> bool,
        what: &'a str,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("cdp".into())
            .spawn(move || read_messages(input, tx))?;
        Ok(Cdp {
            out: Box::new(out),
            incoming: rx,
            next: 0,
            session: None,
            events: VecDeque::new(),
            deadline,
            allow: String::new(),
            cancelled,
            what,
        })
    }

    /// The next message by `until` (None then, when that is before the
    /// deadline), or why there is none.
    fn receive(&mut self, until: Instant) -> io::Result<Option<Value>> {
        loop {
            if (self.cancelled)() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    format!("{}: cancelled", self.what),
                ));
            }
            let now = Instant::now();
            if now >= self.deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("{} took too long", self.what),
                ));
            }
            if now >= until {
                return Ok(None);
            }
            let wait = POLL.min(self.deadline - now).min(until - now);
            match self.incoming.recv_timeout(wait) {
                Ok(msg) => return msg.map(Some),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        format!("{} ended", self.what),
                    ))
                }
            }
        }
    }

    /// Send `method` with `params` to the attached page (if any) without
    /// waiting for the reply; its id.
    fn send(&mut self, method: &str, params: &Value) -> io::Result<u64> {
        self.next += 1;
        let id = self.next;
        let bytes = encode(id, method, params, self.session.as_deref());
        self.out
            .write_all(&bytes)
            .and_then(|()| self.out.flush())
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", self.what)))?;
        Ok(id)
    }

    /// The next message by `until` that is not answered here: a paused
    /// request goes on or fails, a dialog is dismissed.
    fn next_message(&mut self, until: Instant) -> io::Result<Option<Incoming>> {
        loop {
            let Some(msg) = self.receive(until)? else {
                return Ok(None);
            };
            match decode(msg) {
                Some(Incoming::Event(name, params)) if name == "Fetch.requestPaused" => {
                    let url = params["request"]["url"].as_str().unwrap_or_default();
                    let id = &params["requestId"];
                    if !self.allow.is_empty() && url.starts_with(&self.allow) {
                        self.send("Fetch.continueRequest", &json!({ "requestId": id }))?;
                    } else {
                        self.send(
                            "Fetch.failRequest",
                            &json!({ "requestId": id, "errorReason": "BlockedByClient" }),
                        )?;
                    }
                }
                Some(Incoming::Event(name, _)) if name == "Page.javascriptDialogOpening" => {
                    self.send("Page.handleJavaScriptDialog", &json!({ "accept": false }))?;
                }
                other => return Ok(other),
            }
        }
    }

    /// Send `method` with `params` (to the attached page, if any) and wait
    /// for its result.
    pub fn call(&mut self, method: &str, params: Value) -> io::Result<Value> {
        let id = self.send(method, &params)?;
        let never = self.deadline;
        loop {
            match self.next_message(never)? {
                Some(Incoming::Reply(got, result)) if got == id => {
                    return result
                        .map_err(|e| io::Error::other(format!("{}: {method}: {e}", self.what)))
                }
                Some(Incoming::Event(name, params)) => self.keep(name, params),
                _ => {}
            }
        }
    }

    fn keep(&mut self, name: String, params: Value) {
        if self.events.len() >= MAX_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back((name, params));
    }

    /// Drop the events `method` come and not waited for (one a wait gave
    /// up on, come later).
    pub fn forget(&mut self, method: &str) {
        self.events.retain(|(m, _)| m != method);
    }

    /// Wait for the event `method` (perhaps come already) until `until`
    /// at most: its params, or None when that comes first (before the
    /// deadline).
    pub fn wait_event_until(&mut self, method: &str, until: Instant) -> io::Result<Option<Value>> {
        if let Some(i) = self.events.iter().position(|(m, _)| m == method) {
            return Ok(self.events.remove(i).map(|(_, p)| p));
        }
        loop {
            match self.next_message(until)? {
                None => return Ok(None),
                Some(Incoming::Event(name, params)) if name == method => return Ok(Some(params)),
                Some(Incoming::Event(name, params)) => self.keep(name, params),
                Some(Incoming::Reply(..)) => {}
            }
        }
    }

    /// Send the following commands to the browser's first page.
    pub fn attach_page(&mut self) -> io::Result<()> {
        let targets = self.call("Target.getTargets", json!({}))?;
        let page = targets["targetInfos"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|t| t["type"] == "page")
            .and_then(|t| t["targetId"].as_str())
            .map(str::to_string)
            .ok_or_else(|| io::Error::other(format!("{}: no page", self.what)))?;
        let attached = self.call(
            "Target.attachToTarget",
            json!({ "targetId": page, "flatten": true }),
        )?;
        let session = attached["sessionId"]
            .as_str()
            .ok_or_else(|| io::Error::other(format!("{}: no session", self.what)))?;
        self.session = Some(session.to_string());
        Ok(())
    }

    /// The value of the script `expression` run in the page, in the
    /// execution context `context` (an isolated world: the page's scripts
    /// cannot change what it calls) or the page's own. Not awaited: a
    /// promise the page never settles cannot hold it. A script that
    /// throws is an error.
    pub fn evaluate(&mut self, expression: &str, context: Option<i64>) -> io::Result<Value> {
        let mut params = json!({ "expression": expression, "returnByValue": true });
        if let Some(context) = context {
            params["contextId"] = Value::from(context);
        }
        let mut reply = self.call("Runtime.evaluate", params)?;
        if let Some(e) = reply.get("exceptionDetails") {
            let text = e["exception"]["description"]
                .as_str()
                .or_else(|| e["text"].as_str())
                .unwrap_or("exception");
            return Err(io::Error::other(format!("{}: {text}", self.what)));
        }
        Ok(reply["result"]["value"].take())
    }
}

/// The bytes of standard base64 `text` (with or without padding). None
/// when it is not base64.
#[expect(
    clippy::cast_possible_truncation,
    reason = "a group has at most 4 digits, and each byte is the low 8 bits of its part"
)]
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let digit = |c: u8| -> Option<u32> {
        Some(u32::from(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        }))
    };
    let bytes = text.trim_end_matches('=').as_bytes();
    if bytes.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3 + 2);
    for group in bytes.chunks(4) {
        let mut n = 0u32;
        for &c in group {
            n = (n << 6) | digit(c)?;
        }
        n <<= 6 * (4 - group.len() as u32);
        let got = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        out.extend_from_slice(&got[..group.len() - 1]);
    }
    Some(out)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn commands_are_json_ended_by_nul() {
        let bytes = encode(3, "Page.navigate", &json!({"url": "u"}), Some("S1"));
        assert_eq!(bytes.last(), Some(&0));
        let msg: Value = serde_json::from_slice(&bytes[..bytes.len() - 1]).unwrap();
        assert_eq!(
            msg,
            json!({"id": 3, "method": "Page.navigate", "params": {"url": "u"}, "sessionId": "S1"})
        );
        let bytes = encode(1, "Target.getTargets", &json!({}), None);
        let msg: Value = serde_json::from_slice(&bytes[..bytes.len() - 1]).unwrap();
        assert!(msg.get("sessionId").is_none());
    }

    #[test]
    fn replies_events_and_errors_are_told() {
        assert_eq!(
            decode(json!({"id": 2, "result": {"a": 1}})),
            Some(Incoming::Reply(2, Ok(json!({"a": 1}))))
        );
        assert_eq!(
            decode(json!({"id": 2, "error": {"code": -32000, "message": "No target"}})),
            Some(Incoming::Reply(2, Err("No target".into())))
        );
        assert_eq!(
            decode(json!({"method": "Emulation.virtualTimeBudgetExpired", "sessionId": "S"})),
            Some(Incoming::Event(
                "Emulation.virtualTimeBudgetExpired".into(),
                Value::Null
            ))
        );
        assert_eq!(decode(json!({"what": 1})), None);
    }

    #[test]
    fn messages_are_cut_at_nul_and_kept_whole() {
        let mut framer = Framer::new(100);
        let msgs = framer.push(b"{\"id\":1}\0{\"id\":2}\0{\"id\"").unwrap();
        assert_eq!(msgs, [b"{\"id\":1}".to_vec(), b"{\"id\":2}".to_vec()]);
        assert!(framer.push(b":").unwrap().is_empty());
        assert_eq!(framer.push(b"3}\0").unwrap(), [b"{\"id\":3}".to_vec()]);
        assert_eq!(framer.push(b"\0").unwrap(), [Vec::<u8>::new()]);
        // Too long, ended or not, at once or a piece at a time.
        assert!(Framer::new(10).push(&[b'x'; 11]).is_err());
        assert!(Framer::new(10)
            .push(&[[b'x'; 11].as_slice(), &[0]].concat())
            .is_err());
        let mut framer = Framer::new(10);
        assert!(framer.push(&[b'x'; 6]).is_ok());
        assert!(framer.push(&[b'x'; 6]).is_err());
        assert_eq!(
            Framer::new(10)
                .push(&[[b'x'; 10].as_slice(), &[0]].concat())
                .unwrap()
                .len(),
            1
        );
    }

    /// A message as large as a screenshot of 3840x2160 (tens of MB) is cut
    /// out in time linear in its length, read a chunk at a time.
    #[test]
    fn a_large_message_is_read_quickly() {
        let size = 64 << 20;
        let mut framer = Framer::new(MAX_MESSAGE);
        let chunk = vec![b'a'; 1 << 20];
        let start = Instant::now();
        for _ in 0..size / chunk.len() {
            assert!(framer.push(&chunk).unwrap().is_empty());
        }
        let msgs = framer.push(b"\0").unwrap();
        assert_eq!(msgs[0].len(), size);
        // Quadratic took minutes here; linear takes well under a second
        // (an unoptimized build on a slow machine: a few).
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
    }

    /// Requests the page makes go on only to the allowed place, and fail
    /// at once elsewhere; a dialog is dismissed; all while waiting.
    #[test]
    fn requests_are_let_through_or_failed_and_dialogs_dismissed() {
        use std::sync::{Arc, Mutex};
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let (out, input, _thread) = fake_browser(move |method, params, _| {
            log.lock()
                .unwrap()
                .push((method.to_string(), params.clone()));
            match method {
                "Page.navigate" => vec![
                    json!({"method": "Fetch.requestPaused", "params": {"requestId": "r1",
                        "request": {"url": "http://127.0.0.1:9/t/page.html"}}}),
                    json!({"method": "Fetch.requestPaused", "params": {"requestId": "r2",
                        "request": {"url": "https://example.com/x.png"}}}),
                    json!({"method": "Fetch.requestPaused", "params": {"requestId": "r3",
                        "request": {"url": "http://127.0.0.1:99/t/page.html"}}}),
                    json!({"method": "Page.javascriptDialogOpening", "params": {"type": "alert"}}),
                    json!({"result": {"frameId": "F"}}),
                ],
                "Fetch.continueRequest" | "Fetch.failRequest" | "Page.handleJavaScriptDialog" => {
                    vec![json!({"result": {}})]
                }
                _ => vec![json!({"result": {}})],
            }
        });
        let never = || false;
        let mut cdp = Cdp::new(
            out,
            input,
            Instant::now() + Duration::from_secs(10),
            &never,
            "Browser",
        )
        .unwrap();
        cdp.allow = "http://127.0.0.1:9/".into();
        cdp.call("Page.navigate", json!({"url": "u"})).unwrap();
        // The answers are sent before the next command.
        cdp.call("Page.enable", json!({})).unwrap();
        let seen = seen.lock().unwrap().clone();
        let answers: Vec<(String, String)> = seen
            .iter()
            .filter(|(m, _)| m.starts_with("Fetch."))
            .map(|(m, p)| (m.clone(), p["requestId"].as_str().unwrap().to_string()))
            .collect();
        assert_eq!(
            answers,
            [
                ("Fetch.continueRequest".to_string(), "r1".to_string()),
                ("Fetch.failRequest".to_string(), "r2".to_string()),
                ("Fetch.failRequest".to_string(), "r3".to_string()),
            ]
        );
        assert!(seen
            .iter()
            .any(|(m, p)| m == "Page.handleJavaScriptDialog" && p["accept"] == false));
        // Nothing is let through when nothing is allowed.
        assert!(seen
            .iter()
            .filter(|(m, _)| m == "Fetch.failRequest")
            .all(|(_, p)| p["errorReason"] == "BlockedByClient"));
    }

    #[test]
    fn a_wait_can_end_before_the_deadline() {
        let (out, input, _thread) = fake_browser(|_, _, _| Vec::new());
        let never = || false;
        let mut cdp = Cdp::new(
            out,
            input,
            Instant::now() + Duration::from_secs(10),
            &never,
            "Browser",
        )
        .unwrap();
        let start = Instant::now();
        let got = cdp
            .wait_event_until("Never", start + Duration::from_millis(100))
            .unwrap();
        assert_eq!(got, None);
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    /// An event a wait gave up on, come later, is not taken for the next.
    #[test]
    fn a_late_event_can_be_forgotten() {
        let (out, input, _thread) = fake_browser(|_, _, _| {
            vec![
                json!({"method": "Done", "params": {}}),
                json!({"result": {}}),
            ]
        });
        let never = || false;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut cdp = Cdp::new(out, input, deadline, &never, "Browser").unwrap();
        cdp.call("Late", json!({})).unwrap();
        cdp.forget("Done");
        let start = Instant::now();
        let got = cdp
            .wait_event_until("Done", start + Duration::from_millis(100))
            .unwrap();
        assert_eq!(got, None);
    }

    #[test]
    fn decodes_base64() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("aGVsbG8").unwrap(), b"hello");
        assert_eq!(base64_decode("aGk=").unwrap(), b"hi");
        assert_eq!(base64_decode("").unwrap(), b"");
        assert_eq!(base64_decode("+/+/").unwrap(), [0xfb, 0xff, 0xbf]);
        assert!(base64_decode("a").is_none());
        assert!(base64_decode("a b=").is_none());
    }

    /// A browser on the other ends of two pipes, answering with `answer`
    /// (the command's method and params, its session) until the pipe
    /// ends; `None` sends no reply.
    pub fn fake_browser(
        answer: impl Fn(&str, &Value, Option<&str>) -> Vec<Value> + Send + 'static,
    ) -> (io::PipeWriter, io::PipeReader, std::thread::JoinHandle<()>) {
        let (cmd_r, cmd_w) = io::pipe().unwrap();
        let (ev_r, mut ev_w) = io::pipe().unwrap();
        let thread = std::thread::spawn(move || {
            let mut cmd_r = cmd_r;
            let mut framer = Framer::new(MAX_MESSAGE);
            let mut chunk = [0u8; 4096];
            loop {
                let n = match cmd_r.read(&mut chunk) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => n,
                };
                for msg in framer.push(&chunk[..n]).unwrap() {
                    let msg: Value = serde_json::from_slice(&msg).unwrap();
                    let replies = answer(
                        msg["method"].as_str().unwrap(),
                        &msg["params"],
                        msg["sessionId"].as_str(),
                    );
                    for mut reply in replies {
                        if reply.get("method").is_none() {
                            reply["id"] = msg["id"].clone();
                        }
                        let mut bytes = reply.to_string().into_bytes();
                        bytes.push(0);
                        if ev_w.write_all(&bytes).is_err() {
                            return;
                        }
                    }
                }
            }
        });
        (cmd_w, ev_r, thread)
    }

    #[test]
    fn calls_attach_and_wait_for_events() {
        let (out, input, thread) = fake_browser(|method, params, session| match method {
            "Target.getTargets" => vec![json!({"result": {"targetInfos": [
                {"type": "browser", "targetId": "B"},
                {"type": "page", "targetId": "P1"}
            ]}})],
            "Target.attachToTarget" => {
                assert_eq!(params["targetId"], "P1");
                vec![json!({"result": {"sessionId": "S1"}})]
            }
            "Emulation.setVirtualTimePolicy" => {
                assert_eq!(session, Some("S1"));
                // The event comes before the reply.
                vec![
                    json!({"method": "Emulation.virtualTimeBudgetExpired", "params": {}}),
                    json!({"result": {}}),
                ]
            }
            "Runtime.evaluate" if params["expression"] == "1+1" => {
                assert!(params.get("contextId").is_none());
                vec![json!({"result": {"result": {"type": "number", "value": 2}}})]
            }
            "Runtime.evaluate" => {
                assert_eq!(params["contextId"], 3);
                vec![json!({"result": {
                    "result": {"type": "object"},
                    "exceptionDetails": {"text": "Uncaught", "exception": {"description": "Error: boom"}}
                }})]
            }
            _ => vec![json!({"error": {"message": format!("no {method}")}})],
        });
        let never = || false;
        let mut cdp = Cdp::new(
            out,
            input,
            Instant::now() + Duration::from_secs(10),
            &never,
            "Browser",
        )
        .unwrap();
        cdp.attach_page().unwrap();
        cdp.call(
            "Emulation.setVirtualTimePolicy",
            json!({"policy": "pause", "budget": 10}),
        )
        .unwrap();
        let deadline = cdp.deadline;
        assert!(cdp
            .wait_event_until("Emulation.virtualTimeBudgetExpired", deadline)
            .unwrap()
            .is_some());
        assert_eq!(cdp.evaluate("1+1", None).unwrap(), json!(2));
        let err = cdp.evaluate("throw", Some(3)).unwrap_err();
        assert!(err.to_string().contains("Error: boom"), "{err}");
        let err = cdp.call("Nope.nope", json!({})).unwrap_err();
        assert!(err.to_string().contains("no Nope.nope"), "{err}");
        drop(cdp);
        thread.join().unwrap();
    }

    #[test]
    fn a_silent_browser_times_out_or_is_cancelled() {
        let (out, input, _thread) = fake_browser(|_, _, _| Vec::new());
        let never = || false;
        let mut cdp = Cdp::new(
            out,
            input,
            Instant::now() + Duration::from_millis(100),
            &never,
            "Browser",
        )
        .unwrap();
        let start = Instant::now();
        let err = cdp.call("Target.getTargets", json!({})).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(2));

        let (out, input, _thread) = fake_browser(|_, _, _| Vec::new());
        let start = Instant::now();
        let cancel = move || start.elapsed() > Duration::from_millis(50);
        let mut cdp = Cdp::new(
            out,
            input,
            Instant::now() + Duration::from_secs(10),
            &cancel,
            "Browser",
        )
        .unwrap();
        let deadline = cdp.deadline;
        let err = cdp.wait_event_until("Never", deadline).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_browser_that_ends_ends_the_wait() {
        let (cmd_r, cmd_w) = io::pipe().unwrap();
        let (ev_r, ev_w) = io::pipe().unwrap();
        drop((cmd_r, ev_w));
        let never = || false;
        let mut cdp = Cdp::new(
            cmd_w,
            ev_r,
            Instant::now() + Duration::from_secs(10),
            &never,
            "Browser",
        )
        .unwrap();
        assert!(cdp.call("Target.getTargets", json!({})).is_err());
    }
}
