//! A small client of the Chrome DevTools protocol over a pipe (#215): the
//! browser drawing an HTML file ([`crate::html`]) is started with
//! `--remote-debugging-pipe`, reads commands on its fd 3 and writes
//! replies and events on its fd 4, each a JSON message ended by a NUL
//! byte. No port is opened: nothing but kura, which holds the other ends
//! of the two pipes, can reach the browser's DevTools (a page cannot).
//!
//! - [`Cdp::call`] sends a command and waits for its reply, keeping the
//!   events that come meanwhile for [`Cdp::wait_event`].
//! - Every wait ends at [`Cdp::deadline`] ([`io::ErrorKind::TimedOut`]) or
//!   when `cancelled` turns true ([`io::ErrorKind::Interrupted`]), checked
//!   every 20 ms; the browser's process group is killed by its owner then.
//! - A message longer than [`MAX_MESSAGE`] ends the session.

use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

use serde_json::{json, Value};

/// Longest message read from the browser (a screenshot of 8192x8192 in
/// base64 fits).
pub const MAX_MESSAGE: usize = 512 << 20;

/// How often a wait checks the deadline and `cancelled`.
const POLL: Duration = Duration::from_millis(20);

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

/// Tell a message from the browser. None for what is neither a reply nor
/// an event.
pub fn decode(msg: Value) -> Option<Incoming> {
    if let Some(id) = msg.get("id").and_then(Value::as_u64) {
        let result = match msg.get("error") {
            Some(err) => Err(err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("error")
                .to_string()),
            None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
        };
        return Some(Incoming::Reply(id, result));
    }
    let method = msg.get("method")?.as_str()?.to_string();
    Some(Incoming::Event(
        method,
        msg.get("params").cloned().unwrap_or(Value::Null),
    ))
}

/// Cut the NUL-ended messages out of `buf`, leaving a partial one there.
/// Errors when one is longer than `max`.
pub fn take_messages(buf: &mut Vec<u8>, max: usize) -> io::Result<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    while let Some(end) = buf.iter().position(|&b| b == 0) {
        let rest = buf.split_off(end + 1);
        let mut msg = std::mem::replace(buf, rest);
        msg.pop();
        out.push(msg);
    }
    if buf.len() > max || out.iter().any(|m| m.len() > max) {
        return Err(io::Error::other("The browser sent too long a message"));
    }
    Ok(out)
}

/// Read messages from `pipe` until it ends, sending each to `tx`; an
/// error ends it (and is sent).
fn read_messages(mut pipe: impl Read, tx: mpsc::Sender<io::Result<Value>>) {
    let mut buf = Vec::new();
    let mut chunk = vec![0u8; 64 << 10];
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
        buf.extend_from_slice(&chunk[..n]);
        let msgs = match take_messages(&mut buf, MAX_MESSAGE) {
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
    cancelled: &'a dyn Fn() -> bool,
    /// Named in errors ("Browser took longer than …").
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
            cancelled,
            what,
        })
    }

    /// The next message, or why there is none.
    fn receive(&mut self) -> io::Result<Value> {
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
            match self.incoming.recv_timeout(POLL.min(self.deadline - now)) {
                Ok(msg) => return msg,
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

    /// Send `method` with `params` (to the attached page, if any) and wait
    /// for its result.
    pub fn call(&mut self, method: &str, params: Value) -> io::Result<Value> {
        self.next += 1;
        let id = self.next;
        let bytes = encode(id, method, &params, self.session.as_deref());
        self.out
            .write_all(&bytes)
            .and_then(|()| self.out.flush())
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", self.what)))?;
        loop {
            match decode(self.receive()?) {
                Some(Incoming::Reply(got, result)) if got == id => {
                    return result
                        .map_err(|e| io::Error::other(format!("{}: {method}: {e}", self.what)))
                }
                Some(Incoming::Event(name, params)) => self.events.push_back((name, params)),
                _ => {}
            }
        }
    }

    /// Wait for the event `method` (perhaps come already); its params.
    pub fn wait_event(&mut self, method: &str) -> io::Result<Value> {
        if let Some(i) = self.events.iter().position(|(m, _)| m == method) {
            return Ok(self.events.remove(i).map(|(_, p)| p).unwrap_or_default());
        }
        loop {
            if let Some(Incoming::Event(name, params)) = decode(self.receive()?) {
                if name == method {
                    return Ok(params);
                }
                self.events.push_back((name, params));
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

    /// The value of the script `expression` run in the page (awaited when
    /// a promise). A script that throws is an error.
    pub fn evaluate(&mut self, expression: &str) -> io::Result<Value> {
        let reply = self.call(
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
        )?;
        if let Some(e) = reply.get("exceptionDetails") {
            let text = e["exception"]["description"]
                .as_str()
                .or_else(|| e["text"].as_str())
                .unwrap_or("exception");
            return Err(io::Error::other(format!("{}: {text}", self.what)));
        }
        Ok(reply["result"]["value"].clone())
    }
}

/// The bytes of standard base64 `text` (with or without padding). None
/// when it is not base64.
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let digit = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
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
        let mut buf = b"{\"id\":1}\0{\"id\":2}\0{\"id\"".to_vec();
        let msgs = take_messages(&mut buf, 100).unwrap();
        assert_eq!(msgs, [b"{\"id\":1}".to_vec(), b"{\"id\":2}".to_vec()]);
        assert_eq!(buf, b"{\"id\"");
        buf.extend_from_slice(b":3}\0");
        assert_eq!(take_messages(&mut buf, 100).unwrap().len(), 1);
        assert!(buf.is_empty());
        // Too long, ended or not.
        let mut buf = vec![b'x'; 11];
        assert!(take_messages(&mut buf, 10).is_err());
        let mut buf = [vec![b'x'; 11], vec![0]].concat();
        assert!(take_messages(&mut buf, 10).is_err());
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
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = match cmd_r.read(&mut chunk) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => n,
                };
                buf.extend_from_slice(&chunk[..n]);
                for msg in take_messages(&mut buf, MAX_MESSAGE).unwrap() {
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
                vec![json!({"result": {"result": {"type": "number", "value": 2}}})]
            }
            "Runtime.evaluate" => vec![json!({"result": {
                "result": {"type": "object"},
                "exceptionDetails": {"text": "Uncaught", "exception": {"description": "Error: boom"}}
            }})],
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
        cdp.wait_event("Emulation.virtualTimeBudgetExpired")
            .unwrap();
        assert_eq!(cdp.evaluate("1+1").unwrap(), json!(2));
        let err = cdp.evaluate("throw").unwrap_err();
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
        let err = cdp.wait_event("Never").unwrap_err();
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
