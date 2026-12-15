//! `kura mcp`: an MCP server (JSON-RPC 2.0, one message per line on stdin
//! and stdout) through which a coding agent asks the human at kura for
//! something: to look at a file (`show`), to fill one in
//! (`ask_edit`), for the red pen's notes (`get_annotations`), for what is
//! selected (`get_selection`) and for what they did (`human_changes`).
//!
//! It has no tool that changes files: the agent has its own. Each call
//! picks the kura to talk to ([`choose`]) and sends it a request of
//! `kura msg` ([`crate::ipc`]); kura checks it with the AI guard as any
//! request from an AI. `human_changes` reads the log of `kura log` and
//! needs no kura.
//!
//! Which kura: the one named by `KURA_SOCKET` (an agent started from
//! kura's shell); else, among those not in private mode, the ones in the
//! agent's herdr workspace and tab; else the ones whose start folder holds
//! the agent's working folder; of several, the one used last. None of
//! those: the tool says kura is not open.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::ipc::{self, Candidate, Reply, Request};

/// The MCP versions this server speaks, newest first.
const VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// How long `ask_edit` waits for the user by default, in seconds.
pub const DEFAULT_ASK_TIMEOUT: u64 = 600;

/// Marked-up images larger than this are given by path only.
const MAX_IMAGE: u64 = 4 * 1024 * 1024;

/// Where the agent runs, to pick its kura.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Here {
    /// The agent's working folder.
    pub cwd: PathBuf,
    /// `HERDR_WORKSPACE_ID` / `HERDR_TAB_ID`, inside herdr only.
    pub herdr_workspace: Option<String>,
    pub herdr_tab: Option<String>,
}

impl Here {
    /// From the environment the agent started `kura mcp` with.
    pub fn from_env(cwd: PathBuf) -> Here {
        Here::from_vars(cwd, |k| std::env::var(k).ok())
    }

    /// [`Here::from_env`] over `var`. An agent in a terminal of Orca or
    /// T3 Code ([`crate::ade::app_terminal`]) is in no herdr tab: the
    /// herdr variables there came down from where the app was started.
    pub fn from_vars(cwd: PathBuf, var: impl Fn(&str) -> Option<String>) -> Here {
        let env = |k: &str| {
            var(k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let in_herdr = env("HERDR_ENV").as_deref() == Some("1")
            && crate::ade::app_terminal(env("TERM_PROGRAM").as_deref()).is_none();
        Here {
            cwd,
            herdr_workspace: env("HERDR_WORKSPACE_ID").filter(|_| in_herdr),
            herdr_tab: env("HERDR_TAB_ID").filter(|_| in_herdr),
        }
    }
}

/// What the tools say when no kura can be reached: where a kura would be
/// found from `here` ([`choose`]). The herdr tab is named only to an agent
/// inside herdr; anywhere else only the working folder counts.
pub fn no_kura(here: &Here) -> String {
    let place = if here.herdr_workspace.is_some() {
        "in this herdr tab, or in the agent's working folder or a folder above it"
    } else {
        "in the agent's working folder or a folder above it"
    };
    format!(
        "kura is not open for this agent: ask the user to start kura {place} (kura in private mode takes no requests)"
    )
}

fn field<'a>(c: &'a Candidate, key: &str) -> Option<&'a Value> {
    c.info.as_ref()?.get(key)
}

fn text<'a>(c: &'a Candidate, key: &str) -> Option<&'a str> {
    field(c, key)?.as_str()
}

/// Whether `c` takes requests: it says who it is (an old kura does not)
/// and is not in private mode.
fn open_to_ai(c: &Candidate) -> bool {
    c.info.is_some() && field(c, "private").and_then(Value::as_bool) == Some(false)
}

/// Which kura (of `candidates`) the agent at `here` talks to: in its herdr
/// workspace and tab, else with a start folder that holds its working
/// folder; of several, the one used last. Never one in private mode.
pub fn choose(candidates: &[Candidate], here: &Here) -> Option<usize> {
    let open: Vec<usize> = (0..candidates.len())
        .filter(|&i| open_to_ai(&candidates[i]))
        .collect();
    let same_tab = |c: &Candidate| {
        let Some(ws) = here.herdr_workspace.as_deref() else {
            return false;
        };
        text(c, "herdr_workspace") == Some(ws)
            && match (here.herdr_tab.as_deref(), text(c, "herdr_tab")) {
                (Some(mine), Some(its)) => mine == its,
                // A side that does not know its tab: the workspace decides.
                _ => true,
            }
    };
    // Links resolved on both sides (a project reached through one).
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let cwd = real(&here.cwd);
    let holds_cwd = |c: &Candidate| {
        text(c, "dir")
            .is_some_and(|d| here.cwd.starts_with(d) || cwd.starts_with(real(Path::new(d))))
    };
    let last_used = |found: Vec<usize>| {
        found.into_iter().max_by_key(|&i| {
            field(&candidates[i], "last_input_ms")
                .and_then(Value::as_u64)
                .unwrap_or(0)
        })
    };
    let in_tab: Vec<usize> = open
        .iter()
        .copied()
        .filter(|&i| same_tab(&candidates[i]))
        .collect();
    if !in_tab.is_empty() {
        return last_used(in_tab);
    }
    last_used(
        open.into_iter()
            .filter(|&i| holds_cwd(&candidates[i]))
            .collect(),
    )
}

/// How `kura mcp` reaches kura and the log.
#[derive(Clone, Debug, Default)]
pub struct Link {
    pub here: Here,
    /// `KURA_SOCKET`: the kura the agent was started from.
    pub socket: Option<PathBuf>,
    /// The socket folder (tests); `None` for the usual one.
    pub socket_dir: Option<PathBuf>,
    /// The log of what the user did (`kura log`).
    pub log: Option<PathBuf>,
}

impl Link {
    /// Send `request` to the agent's kura.
    fn send(&self, request: &Request) -> Result<Reply, String> {
        if let Some(socket) = &self.socket {
            let info = ipc::send_socket(socket, &Request::Info).ok();
            let named = Candidate {
                socket: socket.clone(),
                info: info.and_then(|mut r| match r.data.remove("info") {
                    Some(Value::Object(m)) => Some(m),
                    _ => None,
                }),
            };
            if open_to_ai(&named) {
                return ipc::send_socket(socket, request);
            }
        }
        let found = ipc::candidates_in(self.socket_dir.as_deref());
        let i = choose(&found, &self.here).ok_or_else(|| no_kura(&self.here))?;
        ipc::send_socket(&found[i].socket, request)
    }

    /// Send `request` and give kura's answer, or why it failed.
    fn ask(&self, request: &Request) -> Result<Map<String, Value>, String> {
        let reply = self.send(request)?;
        match reply.result() {
            Ok(()) => Ok(reply.data),
            Err(e) => Err(match reply.reason.as_deref() {
                Some(r) => format!("{e} ({r})"),
                None => e,
            }),
        }
    }

    /// A path from the agent: relative ones are in its working folder.
    fn path(&self, args: &Map<String, Value>) -> Result<PathBuf, String> {
        let p = args
            .get("path")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
            .ok_or("path is required")?;
        Ok(lexical_join(&self.here.cwd, Path::new(p)))
    }
}

/// `base/path` with `.` and `..` taken out by their text (kura resolves
/// links and refuses what it cannot check).
fn lexical_join(base: &Path, path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in base.join(path).components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// The tools, for `tools/list`.
pub fn tools() -> Value {
    json!([
        {
            "name": "show",
            "title": "Show a file to the user in kura",
            "description": "Put kura's cursor on a file and preview it for the user: images, videos and documents (PDF, Office) in the preview, other files as text. Use it to show what you made and ask the user to check it. A folder is only revealed. Paths outside the folders AI may use, or denied to AI, are refused.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "The file (relative to your working folder, or absolute)."},
                    "page": {"type": "integer", "minimum": 1, "description": "Page of a document to show, from 1."},
                    "fullscreen": {"type": "boolean", "description": "Preview over the whole screen."}
                },
                "required": ["path"]
            },
            "annotations": {"readOnlyHint": true, "openWorldHint": false}
        },
        {
            "name": "ask_edit",
            "title": "Ask the user to fill in a file",
            "description": "Ask the user to fill in a file in their editor (for secrets such as an API key in .env, which you must not see). kura asks the user first; they may decline. Waits until they close the editor and returns only \"saved\", \"cancelled\" or \"timeout\" — never the contents. The file may not exist yet.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "The file (relative to your working folder, or absolute)."},
                    "message": {"type": "string", "description": "What to write, shown to the user (one or two sentences)."},
                    "timeout_seconds": {"type": "integer", "minimum": 1, "maximum": ipc::MAX_ASK_TIMEOUT, "description": "How long to wait for the user to answer (default 600)."}
                },
                "required": ["path"]
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "openWorldHint": false}
        },
        {
            "name": "get_annotations",
            "title": "Get the user's red-pen notes",
            "description": "The requests the user marked up with kura's red pen (`a` in the preview) since you last asked: each marked-up image (the image is attached too) with its numbered notes and the file it is about. Those about files denied to AI are left out.",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {"readOnlyHint": true, "openWorldHint": false}
        },
        {
            "name": "get_selection",
            "title": "Get what the user selected in kura",
            "description": "The folders of kura's two panes, the entry under the cursor and the marked entries (places denied to AI are hidden).",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {"readOnlyHint": true, "openWorldHint": false}
        },
        {
            "name": "human_changes",
            "title": "What the user did to files in kura",
            "description": "What the user did to files in kura (copies, moves, renames, deletions, undos), oldest first, one JSON object per line — the log of `kura log`. Read it before you work on files the user may have moved.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "since": {"type": "string", "description": "Only from this time on: 30s, 10m, 2h, 3d, or 2026-11-30T12:00:00Z."},
                    "under": {"type": "string", "description": "Only what touched this folder (relative to your working folder, or host:/path)."}
                }
            },
            "annotations": {"readOnlyHint": true, "openWorldHint": false}
        }
    ])
}

/// A tool's result: `content` (text, images), failed or not.
fn result(content: Vec<Value>, is_error: bool) -> Value {
    json!({ "content": content, "isError": is_error })
}

fn text_content(text: impl Into<String>) -> Value {
    json!({ "type": "text", "text": text.into() })
}

fn tool_error(text: impl Into<String>) -> Value {
    result(vec![text_content(text)], true)
}

/// Carry out the tool `name`.
pub fn call_tool(link: &Link, name: &str, args: &Map<String, Value>) -> Value {
    let outcome = match name {
        "show" => show(link, args),
        "ask_edit" => ask_edit(link, args),
        "get_annotations" => annotations(link),
        "get_selection" => link.ask(&Request::State).map(|mut d| {
            vec![text_content(json_text(
                &d.remove("state").unwrap_or_default(),
            ))]
        }),
        "human_changes" => human_changes(link, args),
        other => Err(format!("unknown tool: {other}")),
    };
    match outcome {
        Ok(content) => result(content, false),
        Err(e) => tool_error(e),
    }
}

fn json_text(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

fn show(link: &Link, args: &Map<String, Value>) -> Result<Vec<Value>, String> {
    let path = link.path(args)?;
    let page = match args.get("page") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_u64()
                .filter(|&p| p >= 1)
                .and_then(|p| usize::try_from(p).ok())
                .ok_or("page must be a whole number from 1")?,
        ),
    };
    let fullscreen = args
        .get("fullscreen")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    link.ask(&Request::Show {
        path: path.clone(),
        page,
        fullscreen,
    })?;
    Ok(vec![text_content(format!(
        "kura shows {} to the user.",
        path.display()
    ))])
}

fn ask_edit(link: &Link, args: &Map<String, Value>) -> Result<Vec<Value>, String> {
    let path = link.path(args)?;
    let message = args
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let timeout = match args.get("timeout_seconds") {
        None | Some(Value::Null) => DEFAULT_ASK_TIMEOUT,
        Some(v) => v
            .as_u64()
            .filter(|t| (1..=ipc::MAX_ASK_TIMEOUT).contains(t))
            .ok_or(format!(
                "timeout_seconds must be 1 to {}",
                ipc::MAX_ASK_TIMEOUT
            ))?,
    };
    let data = link.ask(&Request::AskEdit {
        path: path.clone(),
        message,
        timeout,
    })?;
    // Nothing but the word, whatever kura says.
    let Some(word @ ("saved" | "cancelled" | "timeout")) =
        data.get("result").and_then(Value::as_str)
    else {
        return Err("kura gave no answer".into());
    };
    Ok(vec![text_content(json_text(&json!({
        "path": args.get("path"),
        "result": word,
    })))])
}

fn annotations(link: &Link) -> Result<Vec<Value>, String> {
    let data = link.ask(&Request::Annotations)?;
    let list = data
        .get("annotations")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut content = vec![text_content(json_text(&json!({
        "annotations": list,
        "withheld": data.get("withheld").cloned().unwrap_or(json!(0)),
    })))];
    for a in &list {
        let Some(image) = a.get("image").and_then(Value::as_str) else {
            continue;
        };
        let small = std::fs::metadata(image).is_ok_and(|m| m.len() <= MAX_IMAGE);
        if let Some(bytes) = small.then(|| std::fs::read(image).ok()).flatten() {
            content.push(json!({
                "type": "image",
                "data": base64(&bytes),
                "mimeType": "image/png",
            }));
        }
    }
    Ok(content)
}

fn human_changes(link: &Link, args: &Map<String, Value>) -> Result<Vec<Value>, String> {
    let arg = |k: &str| {
        args.get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let (text, status) = crate::human_log::run_cli(
        arg("since"),
        arg("under"),
        true,
        &link.here.cwd,
        link.log.as_deref(),
    );
    if status != 0 {
        return Err(text.trim_start_matches("kura: ").trim_end().to_string());
    }
    Ok(vec![text_content(if text.is_empty() {
        "(no changes)".to_string()
    } else {
        text
    })])
}

/// Standard base64 (with padding).
pub fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A JSON-RPC error answer.
fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// Answer one message (a line of stdin); `None` for a notification.
pub fn handle(line: &str, link: &Link) -> Option<Value> {
    let msg: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return Some(rpc_error(Value::Null, -32700, &format!("parse error: {e}"))),
    };
    let Some(method) = msg.get("method").and_then(Value::as_str) else {
        // An answer to us (we ask nothing), or not a request.
        return msg
            .get("id")
            .filter(|_| msg.get("result").is_none() && msg.get("error").is_none())
            .map(|id| rpc_error(id.clone(), -32600, "invalid request"));
    };
    // A notification (`notifications/initialized`, `.../cancelled`).
    let id = msg.get("id")?.clone();
    let empty = Map::new();
    let params = msg
        .get("params")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let result = match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let version = asked
                .filter(|v| VERSIONS.contains(v))
                .unwrap_or(VERSIONS[0]);
            json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "kura",
                    "title": "kura",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "instructions": "Tools to ask the human at kura (a two-pane file manager) for something: show them a file you made (show), have them fill in a secret you must not see (ask_edit), read their red-pen notes (get_annotations), what they selected (get_selection) and what they did to files (human_changes). None of them changes files.",
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools() }),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(rpc_error(id, -32602, "tools/call needs a name"));
            };
            let args = params
                .get("arguments")
                .and_then(Value::as_object)
                .unwrap_or(&empty);
            if !tools()
                .as_array()
                .is_some_and(|t| t.iter().any(|t| t["name"] == name))
            {
                return Some(rpc_error(id, -32602, &format!("unknown tool: {name}")));
            }
            call_tool(link, name, args)
        }
        other => return Some(rpc_error(id, -32601, &format!("method not found: {other}"))),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

/// `kura mcp`: answer messages on stdin until it closes. Returns the exit
/// status.
pub fn run(cwd: &Path) -> i32 {
    let link = Link {
        here: Here::from_env(cwd.to_path_buf()),
        socket: std::env::var_os(ipc::SOCKET_ENV)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from),
        socket_dir: None,
        log: crate::human_log::log_path_from_env(),
    };
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(answer) = handle(&line, &link) {
            let mut text = answer.to_string();
            text.push('\n');
            if stdout
                .write_all(text.as_bytes())
                .and_then(|()| stdout.flush())
                .is_err()
            {
                break;
            }
        }
    }
    0
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use crate::agent_msg::SentAnnotation;
    use crate::app::App;
    use crate::command::Command;
    use crate::mode::Mode;
    use std::fs;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc};
    use std::time::Duration;

    fn cand(info: Value) -> Candidate {
        Candidate {
            socket: PathBuf::from("/s"),
            info: info.as_object().cloned(),
        }
    }

    fn here(cwd: &str, ws: Option<&str>, tab: Option<&str>) -> Here {
        Here {
            cwd: PathBuf::from(cwd),
            herdr_workspace: ws.map(String::from),
            herdr_tab: tab.map(String::from),
        }
    }

    #[test]
    fn an_agent_in_orca_or_t3_code_is_in_no_herdr_tab() {
        let from = |program: Option<&str>| {
            Here::from_vars(PathBuf::from("/p"), |k| match k {
                "HERDR_ENV" => Some("1".into()),
                "HERDR_WORKSPACE_ID" => Some(" w1 ".into()),
                "HERDR_TAB_ID" => Some("t1".into()),
                "TERM_PROGRAM" => program.map(String::from),
                _ => None,
            })
        };
        assert_eq!(from(None), here("/p", Some("w1"), Some("t1")));
        assert_eq!(from(Some("tmux")), here("/p", Some("w1"), Some("t1")));
        // The herdr variables came down from where the app was started:
        // the working folder picks the kura.
        assert_eq!(from(Some("Orca")), here("/p", None, None));
        assert_eq!(from(Some("t3code")), here("/p", None, None));
    }

    #[test]
    fn the_kura_in_the_same_tab_comes_first_then_the_working_folder() {
        let all = [
            // 0: the working folder, used last.
            cand(json!({"dir": "/p", "private": false, "last_input_ms": 50})),
            // 1, 2: the agent's workspace, another tab and its tab.
            cand(
                json!({"dir": "/x", "herdr_workspace": "w1", "herdr_tab": "t2", "private": false, "last_input_ms": 40}),
            ),
            cand(
                json!({"dir": "/x", "herdr_workspace": "w1", "herdr_tab": "t1", "private": false, "last_input_ms": 10}),
            ),
        ];
        assert_eq!(
            choose(&all, &here("/p/sub", Some("w1"), Some("t1"))),
            Some(2)
        );
        // Another tab of the workspace: the working folder decides.
        assert_eq!(
            choose(&all, &here("/p/sub", Some("w1"), Some("t9"))),
            Some(0)
        );
        // Outside herdr: the working folder.
        assert_eq!(choose(&all, &here("/p", None, None)), Some(0));
        // A folder no kura holds (`/pq` is not in `/p`).
        assert_eq!(choose(&all, &here("/pq", None, None)), None);
        // A tab the agent does not know: the workspace decides; the last
        // used of several.
        assert_eq!(choose(&all, &here("/q", Some("w1"), None)), Some(1));
    }

    #[test]
    fn private_and_old_kura_are_never_chosen() {
        let all = [
            cand(json!({"dir": "/p", "private": true, "last_input_ms": 99})),
            Candidate {
                socket: PathBuf::from("/old"),
                info: None,
            },
            cand(json!({"dir": "/p"})),
        ];
        assert_eq!(choose(&all, &here("/p", None, None)), None);
        let mut all = all.to_vec();
        all.push(cand(
            json!({"dir": "/p", "private": false, "last_input_ms": 1}),
        ));
        assert_eq!(choose(&all, &here("/p", None, None)), Some(3));
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[0xff, 0xfe]), "//4=");
    }

    #[test]
    fn paths_are_taken_from_the_working_folder() {
        let p = |s: &str| lexical_join(Path::new("/w/proj"), Path::new(s));
        assert_eq!(p("a.txt"), PathBuf::from("/w/proj/a.txt"));
        assert_eq!(p("./sub/../b"), PathBuf::from("/w/proj/b"));
        assert_eq!(p("/abs/c"), PathBuf::from("/abs/c"));
    }

    fn call(link: &Link, id: u64, method: &str, params: Value) -> Value {
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        handle(&msg.to_string(), link).expect("an answer")
    }

    fn tool(link: &Link, name: &str, args: Value) -> (bool, String) {
        let r = call(
            link,
            9,
            "tools/call",
            json!({"name": name, "arguments": args}),
        );
        let res = &r["result"];
        let text = res["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        (res["isError"].as_bool().unwrap(), text)
    }

    #[test]
    fn speaks_json_rpc() {
        let link = Link::default();
        let r = call(
            &link,
            1,
            "initialize",
            json!({"protocolVersion": "2025-03-26"}),
        );
        assert_eq!(r["id"], 1);
        assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
        assert!(r["result"]["capabilities"]["tools"].is_object());
        // A version it does not know: its newest.
        let r = call(
            &link,
            2,
            "initialize",
            json!({"protocolVersion": "1999-01-01"}),
        );
        assert_eq!(r["result"]["protocolVersion"], VERSIONS[0]);
        // Notifications are not answered.
        let note = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        assert_eq!(handle(&note.to_string(), &link), None);
        assert_eq!(call(&link, 3, "ping", json!({}))["result"], json!({}));
        assert_eq!(
            call(&link, 4, "resources/list", json!({}))["error"]["code"],
            -32601
        );
        assert_eq!(handle("{nope", &link).unwrap()["error"]["code"], -32700);
        let r = call(
            &link,
            5,
            "tools/call",
            json!({"name": "delete", "arguments": {}}),
        );
        assert_eq!(r["error"]["code"], -32602);
    }

    #[test]
    fn the_tools_change_no_files() {
        let names: Vec<String> = tools()
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            names,
            [
                "show",
                "ask_edit",
                "get_annotations",
                "get_selection",
                "human_changes"
            ]
        );
    }

    /// A kura on a socket of its own, answering with a real [`App`] on a
    /// thread of its own: the start folder `proj` (with `a.txt`, `doc.txt`
    /// and `.env`, denied to AI) and `out` outside it. A question to fill
    /// in a file is answered as `user` says: `Some(text)` writes `text`
    /// into the file (as the editor would) and says yes, `None` declines.
    struct FakeKura {
        _tmp: tempfile::TempDir,
        sockets: tempfile::TempDir,
        _server: ipc::Server,
        stop: Arc<AtomicBool>,
        proj: PathBuf,
        out: PathBuf,
        link: Link,
    }

    impl Drop for FakeKura {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
        }
    }

    fn fake_kura(
        private: bool,
        user: Option<&'static str>,
        seed: fn(&mut App, &Path),
    ) -> Option<FakeKura> {
        let sockets = crate::test_socket::short_dir("kura-mcp-")?;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (proj, out) = (root.join("proj"), root.join("out"));
        fs::create_dir_all(proj.join(".kura/annotations")).unwrap();
        fs::create_dir_all(&out).unwrap();
        fs::write(proj.join("a.txt"), "a").unwrap();
        fs::write(proj.join(".env"), "API_KEY=old-secret").unwrap();
        fs::write(out.join("o.txt"), "o").unwrap();
        let vars = crate::ade::AdeVars {
            herdr_env: Some("1".into()),
            herdr_workspace_id: Some("w1".into()),
            herdr_tab_id: Some("t1".into()),
            ..Default::default()
        };
        let info = Arc::new(ipc::Info::new(4242, &vars));
        info.set_dir(Some(proj.clone()));
        info.set_private(private);
        let (tx, rx) = mpsc::channel::<ipc::Incoming>();
        let socket = sockets.path().join(ipc::socket_name(4242));
        let server = crate::test_socket::bound(ipc::Server::start_at(socket, tx, |r| r, info))?;
        let stop = Arc::new(AtomicBool::new(false));
        let (thread_stop, thread_proj, log) =
            (Arc::clone(&stop), proj.clone(), root.join("ai.log"));
        std::thread::spawn(move || {
            let picker = ratatui_image::picker::Picker::halfblocks();
            let mut app = App::with_dir(picker, thread_proj.clone()).unwrap();
            let src = crate::guard::Sources {
                launch_dir: thread_proj.clone(),
                deny: vec![".env".into()],
                ..Default::default()
            };
            app.guard.policy = crate::guard::Policy::build(&src).0;
            app.guard.log = Some(log);
            seed(&mut app, &thread_proj);
            while !thread_stop.load(Ordering::SeqCst) {
                let Ok(incoming) = rx.recv_timeout(Duration::from_millis(20)) else {
                    app.collect_tasks();
                    continue;
                };
                if let Some((request, responder)) = incoming.take() {
                    app.handle_incoming(request, responder);
                }
                app.collect_tasks();
                if matches!(app.mode, Mode::AskEdit) {
                    match user {
                        Some(text) => {
                            let path = app.ask.as_ref().unwrap().path.clone();
                            let _ = app.apply(Command::ConfirmAskEdit);
                            let before = crate::ask_edit::stamp(&path);
                            fs::write(&path, text).unwrap();
                            let after = crate::ask_edit::stamp(&path);
                            app.pending.ask_edit = false;
                            app.finish_ask_edit(crate::ask_edit::finished(true, &before, &after));
                        }
                        None => {
                            let _ = app.apply(Command::Back);
                        }
                    }
                }
            }
        });
        let link = Link {
            here: here(proj.to_str().unwrap(), Some("w1"), Some("t1")),
            socket: None,
            socket_dir: Some(sockets.path().to_path_buf()),
            log: Some(root.join("human.log")),
        };
        Some(FakeKura {
            _tmp: tmp,
            sockets,
            _server: server,
            stop,
            proj,
            out,
            link,
        })
    }

    fn no_seed(_: &mut App, _: &Path) {}

    /// The user copies `b.txt` into `sub` (in the start folder) on a
    /// thread, held at the gate `go` next to the start folder; the cursor
    /// is then on `a.txt`.
    fn copying(app: &mut App, proj: &Path) {
        use crate::vfs::Location;
        fs::write(proj.join("b.txt"), "b").unwrap();
        fs::create_dir(proj.join("sub")).unwrap();
        let gate = proj.parent().unwrap().join("go");
        let gated: Arc<dyn crate::vfs::Fs> = Arc::new(crate::task::gate::Gated {
            open: gate,
            busy: None,
        });
        let local = |p: PathBuf| Location::Local(p);
        app.left =
            crate::app::Pane::with_fs(Arc::clone(&gated), local(proj.to_path_buf())).unwrap();
        app.right = crate::app::Pane::with_fs(gated, local(proj.join("sub"))).unwrap();
        app.background.tasks.threaded = true;
        // An AI's copy is answered while it still waits: soon, well
        // within the time the sender waits.
        app.background.tasks.reply_after = Duration::from_millis(300);
        let select = |app: &mut App, name: &str| {
            let pane = app.current_pane_mut();
            pane.selected = pane
                .items
                .iter()
                .position(|e| e.file_name() == name)
                .unwrap();
        };
        select(app, "b.txt");
        let _ = app.apply(Command::CopyToOther);
        select(app, "a.txt");
    }

    #[test]
    fn kura_msg_and_mcp_are_answered_while_a_copy_runs() {
        let Some(k) = fake_kura(false, None, copying) else {
            return;
        };
        let socket = k.sockets.path().join(ipc::socket_name(4242));
        let target = ipc::Target::Socket(socket);
        // `kura msg state`: at once, with the copy held at the gate.
        let start = std::time::Instant::now();
        let reply = ipc::send(&target, &ipc::Request::State).unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(reply.ok, "{:?}", reply.error);
        let tasks = &reply.data["state"]["tasks"];
        assert_eq!(tasks[0]["state"], "running", "{tasks}");
        assert_eq!(tasks[0]["job"], "copy");
        // `kura mcp`: a tool that asks kura is answered too.
        let start = std::time::Instant::now();
        let (err, text) = tool(&k.link, "get_selection", json!({}));
        assert!(!err, "{text}");
        assert!(start.elapsed() < Duration::from_secs(2));
        // An AI's copy waits behind the user's: it is answered within the
        // time the sender waits, with its task.
        let copy = ipc::Request::Do {
            action: "copy_to_other".into(),
            count: 1,
        };
        let reply = ipc::send(&target, &copy).unwrap();
        assert!(reply.ok, "{:?}", reply.error);
        assert_eq!(reply.data["task"]["state"], "queued");
        // Open the gate: both copies finish.
        fs::write(k.proj.parent().unwrap().join("go"), "").unwrap();
        let start = std::time::Instant::now();
        loop {
            let reply = ipc::send(&target, &ipc::Request::State).unwrap();
            if reply.data["state"]["tasks"] == json!([]) {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "still copying");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(k.proj.join("sub/b.txt").exists());
        assert!(k.proj.join("sub/a.txt").exists());
    }

    #[test]
    fn ask_edit_returns_only_the_word_even_for_a_secret() {
        let Some(k) = fake_kura(false, Some("API_KEY=new-secret"), no_seed) else {
            return;
        };
        let (err, text) = tool(
            &k.link,
            "ask_edit",
            json!({"path": ".env", "message": "Put the key"}),
        );
        assert!(!err, "{text}");
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v, json!({"path": ".env", "result": "saved"}));
        assert!(!text.contains("secret"));
        assert_eq!(
            fs::read_to_string(k.proj.join(".env")).unwrap(),
            "API_KEY=new-secret"
        );
        // A file outside the folders AI may use is refused before asking.
        let outside = k.out.join("o.txt");
        let (err, text) = tool(&k.link, "ask_edit", json!({"path": outside}));
        assert!(err);
        assert!(text.contains("outside"), "{text}");
        assert_eq!(fs::read_to_string(&outside).unwrap(), "o");
    }

    #[test]
    fn ask_edit_says_cancelled_when_the_user_declines() {
        let Some(k) = fake_kura(false, None, no_seed) else {
            return;
        };
        let (err, text) = tool(
            &k.link,
            "ask_edit",
            json!({"path": "a.txt", "timeout_seconds": 30}),
        );
        assert!(!err, "{text}");
        assert!(text.contains("\"cancelled\""), "{text}");
        let (err, text) = tool(
            &k.link,
            "ask_edit",
            json!({"path": "a.txt", "timeout_seconds": 0}),
        );
        assert!(err, "{text}");
    }

    #[test]
    fn show_and_selection_go_through_the_ai_guard() {
        let Some(k) = fake_kura(false, None, no_seed) else {
            return;
        };
        let (err, text) = tool(&k.link, "show", json!({"path": "a.txt"}));
        assert!(!err, "{text}");
        let (err, text) = tool(&k.link, "get_selection", json!({}));
        assert!(!err, "{text}");
        let state: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(state["left"]["cursor"], "a.txt");
        assert_eq!(state["preview"], true);
        // Denied and outside: refused.
        let (err, text) = tool(&k.link, "show", json!({"path": ".env"}));
        assert!(err && text.contains("denied"), "{text}");
        assert!(!text.contains("secret"));
        let (err, text) = tool(&k.link, "show", json!({"path": k.out.join("o.txt")}));
        assert!(err && text.contains("outside"), "{text}");
        let (err, _) = tool(&k.link, "show", json!({"path": "a.txt", "page": 0}));
        assert!(err);
    }

    fn seed_annotations(app: &mut App, proj: &Path) {
        let dir = proj.join(".kura/annotations");
        fs::write(dir.join("a-1.png"), b"PNG1").unwrap();
        fs::write(dir.join(".env-1.png"), b"PNG2").unwrap();
        let sent = |image: &str, file: &str, denied: bool| SentAnnotation {
            image: dir.join(image),
            file: proj.join(file),
            host: None,
            remote: false,
            page: Some(1),
            notes: vec!["① make it red".into()],
            denied,
            time: "2026-12-03T00:00:00.000Z".into(),
        };
        app.agent.keep_annotation(sent("a-1.png", "a.txt", false));
        app.agent.keep_annotation(sent(".env-1.png", ".env", true));
        // On an ssh host `[ai] allow` does not name: withheld too.
        app.agent.keep_annotation(SentAnnotation {
            host: Some("web".into()),
            remote: true,
            file: PathBuf::from("/srv/secret.pdf"),
            ..sent("a-1.png", "a.txt", false)
        });
    }

    #[test]
    fn get_annotations_gives_the_notes_and_images_once() {
        let Some(k) = fake_kura(false, None, seed_annotations) else {
            return;
        };
        let r = call(&k.link, 1, "tools/call", json!({"name": "get_annotations"}));
        let content = r["result"]["content"].as_array().unwrap();
        let v: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(v["withheld"], 2);
        let list = v["annotations"].as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["page"], 2);
        assert_eq!(list[0]["notes"][0], "① make it red");
        assert_eq!(content.len(), 2);
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["data"], base64(b"PNG1"));
        // Taken out: nothing new the second time.
        let (_, text) = tool(&k.link, "get_annotations", json!({}));
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["annotations"], json!([]));
    }

    #[test]
    fn a_kura_in_private_mode_is_not_open() {
        let Some(k) = fake_kura(true, None, no_seed) else {
            return;
        };
        let (err, text) = tool(&k.link, "get_selection", json!({}));
        assert!(err);
        assert_eq!(text, no_kura(&k.link.here));
        // Named by KURA_SOCKET: not either.
        let mut link = k.link.clone();
        link.socket = Some(
            k.link
                .socket_dir
                .as_ref()
                .unwrap()
                .join(ipc::socket_name(4242)),
        );
        link.socket_dir = Some(k.proj.join("no-sockets"));
        assert_eq!(
            tool(&link, "show", json!({"path": "a.txt"})).1,
            no_kura(&link.here)
        );
    }

    #[test]
    fn no_kura_names_the_herdr_tab_only_to_an_agent_inside_herdr() {
        let vars = |pairs: &'static [(&'static str, &'static str)]| {
            Here::from_vars(PathBuf::from("/proj"), move |k| {
                pairs
                    .iter()
                    .find(|(name, _)| *name == k)
                    .map(|(_, v)| (*v).to_string())
            })
        };
        let herdr = &[("HERDR_ENV", "1"), ("HERDR_WORKSPACE_ID", "w1")];
        assert!(no_kura(&vars(herdr)).contains("herdr tab"));
        // Outside herdr (tmux, Rex, a plain terminal), and in a terminal of
        // Orca with herdr's variables handed down: only the folder.
        let orca = &[
            ("HERDR_ENV", "1"),
            ("HERDR_WORKSPACE_ID", "w1"),
            ("TERM_PROGRAM", "Orca"),
        ];
        for outside in [&[][..], &[("TMUX", "/tmp/t,1,0")][..], &orca[..]] {
            let text = no_kura(&vars(outside));
            assert!(!text.contains("herdr"), "{text}");
            assert!(text.contains("working folder"), "{text}");
            assert!(text.contains("private mode"), "{text}");
        }
    }

    #[test]
    fn human_changes_reads_the_log_without_kura() {
        let tmp = tempfile::tempdir().unwrap();
        let link = Link {
            here: here(tmp.path().to_str().unwrap(), None, None),
            log: Some(tmp.path().join("none.log")),
            ..Link::default()
        };
        let (err, text) = tool(&link, "human_changes", json!({"since": "1h"}));
        assert!(!err, "{text}");
        assert_eq!(text, "(no changes)");
        let (err, _) = tool(&link, "human_changes", json!({"since": "soon"}));
        assert!(err);
    }
}
