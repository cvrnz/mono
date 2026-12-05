//! Claude Code sessions: the `claude` CLI run headless (stream-json in and out), and the
//! transcripts it keeps in ~/.claude/projects.

use crate::proc::{expand_home, home_dir};
use crate::Emit;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

/// Longest string kept in a transcript sent to the page (tool output, pasted images).
const MAX_TEXT: usize = 20_000;

struct Proc {
    pid: u32,
    stdin: ChildStdin,
}

pub struct Claude {
    all: Arc<Mutex<HashMap<String, Proc>>>,
    emit: Emit,
}

#[derive(Deserialize)]
pub struct StartArgs {
    id: String,
    cwd: String,
    resume: Option<String>,
    mode: Option<String>,
}

#[derive(Deserialize)]
pub struct SendArgs {
    id: String,
    message: Value,
}

#[derive(Deserialize)]
pub struct IdArgs {
    id: String,
}

#[derive(Deserialize)]
pub struct CwdArgs {
    cwd: String,
}

#[derive(Deserialize)]
pub struct TranscriptArgs {
    cwd: String,
    session: String,
}

#[derive(Serialize)]
pub struct Empty {}

#[derive(Serialize, Debug, PartialEq)]
pub struct SessionInfo {
    pub id: String,
    pub title: String,
    /// Last written, in ms since 1970.
    pub updated: u64,
}

/// The folder Claude Code keeps a working directory's sessions in: every character but letters
/// and digits becomes a dash (/Users/me/my.app → -Users-me-my-app).
pub fn sessions_dir(home: &Path, cwd: &str) -> PathBuf {
    let name: String = cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    home.join(".claude").join("projects").join(name)
}

fn valid_session(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

fn cwd_of(cwd: &str) -> String {
    let p = expand_home(cwd);
    std::fs::canonicalize(&p).unwrap_or(p).to_string_lossy().into_owned()
}

impl Claude {
    pub fn new(emit: Emit) -> Self {
        Claude { all: Default::default(), emit }
    }

    pub fn start(&self, a: StartArgs) -> Result<Empty, String> {
        self.stop(IdArgs { id: a.id.clone() });
        let mode = a.mode.as_deref().unwrap_or("auto");
        let mut cmd = Command::new("claude");
        cmd.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--include-partial-messages"]);
        cmd.args(["--permission-mode", mode]);
        if let Some(s) = a.resume.as_deref() {
            if !valid_session(s) {
                return Err(format!("not a session id: {s}"));
            }
            cmd.args(["--resume", s]);
        }
        let cwd = expand_home(&a.cwd);
        cmd.current_dir(if cwd.is_dir() { cwd } else { home_dir() });
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => "Claude Code isn't installed: there's no claude command on the PATH".to_string(),
            _ => format!("couldn't start claude: {e}"),
        })?;
        let pid = child.id();
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let stderr = child.stderr.take().ok_or("no stderr")?;
        self.all.lock().unwrap().insert(a.id.clone(), Proc { pid, stdin });

        let (emit, id) = (self.emit.clone(), a.id.clone());
        let errors = std::thread::spawn(move || {
            let mut text = String::new();
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                emit("claude.stderr", json!({ "id": id, "text": line }));
                text.push_str(&line);
                text.push('\n');
            }
            text
        });
        let (emit, all, id) = (self.emit.clone(), self.all.clone(), a.id);
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    emit("claude.line", json!({ "id": id, "line": v }));
                }
            }
            let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
            let stderr = errors.join().unwrap_or_default();
            let mut all = all.lock().unwrap();
            if all.get(&id).is_some_and(|p| p.pid == pid) {
                all.remove(&id);
            }
            drop(all);
            emit("claude.exit", json!({ "id": id, "code": code, "stderr": stderr }));
        });
        Ok(Empty {})
    }

    pub fn send(&self, a: SendArgs) -> Result<Empty, String> {
        let mut all = self.all.lock().unwrap();
        let p = all.get_mut(&a.id).ok_or("Claude isn't running")?;
        let mut line = serde_json::to_string(&a.message).map_err(|e| e.to_string())?;
        line.push('\n');
        p.stdin.write_all(line.as_bytes()).and_then(|_| p.stdin.flush()).map_err(|e| e.to_string())?;
        Ok(Empty {})
    }

    pub fn stop(&self, a: IdArgs) -> Empty {
        if let Some(p) = self.all.lock().unwrap().remove(&a.id) {
            drop(p.stdin);
            unsafe { libc::kill(p.pid as i32, libc::SIGTERM) };
        }
        Empty {}
    }

    pub fn stop_all(&self) {
        let ids: Vec<String> = self.all.lock().unwrap().keys().cloned().collect();
        ids.into_iter().for_each(|id| {
            self.stop(IdArgs { id });
        });
    }
}

pub fn sessions(a: CwdArgs) -> Vec<SessionInfo> {
    let dir = sessions_dir(&home_dir(), &cwd_of(&a.cwd));
    let Ok(entries) = std::fs::read_dir(&dir) else { return vec![] };
    let mut out: Vec<SessionInfo> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let path = e.path();
            let id = path.file_stem()?.to_str()?.to_string();
            if path.extension()? != "jsonl" || !valid_session(&id) {
                return None;
            }
            let updated = e.metadata().ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64;
            let title = session_title(&path)?;
            Some(SessionInfo { id, title, updated })
        })
        .collect();
    out.sort_by(|a, b| b.updated.cmp(&a.updated));
    out
}

fn read_range(path: &Path, from_end: bool, len: u64) -> String {
    let Ok(mut f) = std::fs::File::open(path) else { return String::new() };
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    let start = if from_end { size.saturating_sub(len) } else { 0 };
    let _ = f.seek(SeekFrom::Start(start));
    let mut buf = vec![];
    let _ = f.take(len).read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf).into_owned();
    // A slice from the middle starts partway into a line.
    if start > 0 {
        text.split_once('\n').map(|(_, rest)| rest.to_string()).unwrap_or_default()
    } else {
        text
    }
}

/// What a prompt says, or None for one Claude Code wrote itself (command output, reminders).
fn prompt_text(entry: &Value) -> Option<String> {
    if entry["type"] != "user" || entry["isMeta"] == true || entry["isCompactSummary"] == true || entry["isSidechain"] == true {
        return None;
    }
    let content = &entry["message"]["content"];
    let text = match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks.iter().find(|b| b["type"] == "text").and_then(|b| b["text"].as_str())?.to_string(),
        _ => return None,
    };
    let text = text.trim();
    (!text.is_empty() && !text.starts_with('<') && !text.starts_with("[Request interrupted")).then(|| text.to_string())
}

fn one_line(s: &str) -> String {
    let line = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > 120 {
        line.chars().take(119).collect::<String>() + "…"
    } else {
        line
    }
}

/// A session's name the way /resume shows it: its own name, else the one Claude gave it, else its
/// first prompt. None for a session nobody typed anything into.
pub fn session_title(path: &Path) -> Option<String> {
    let (mut custom, mut ai, mut summary, mut last) = (None, None, None, None);
    for line in read_range(path, true, 256 * 1024).lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let text = |k: &str| v[k].as_str().map(str::to_string);
        match v["type"].as_str() {
            Some("custom-title") => custom = text("customTitle"),
            Some("ai-title") => ai = text("aiTitle"),
            Some("summary") => summary = text("summary"),
            Some("last-prompt") => last = text("lastPrompt"),
            _ => {}
        }
    }
    let first = || read_range(path, false, 256 * 1024).lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find_map(|v| prompt_text(&v));
    custom.or(ai).or(summary).or_else(first).or(last).filter(|t| !t.trim().is_empty()).map(|t| one_line(&t))
}

fn slim(v: &mut Value) {
    match v {
        Value::String(s) if s.len() > MAX_TEXT => {
            let mut end = MAX_TEXT;
            while !s.is_char_boundary(end) {
                end -= 1;
            }
            s.truncate(end);
            s.push_str("\n…");
        }
        Value::Array(a) => a.iter_mut().for_each(slim),
        Value::Object(o) => o.values_mut().for_each(slim),
        _ => {}
    }
}

/// The conversation of a session as its user and assistant messages, oldest first: the branch that
/// ends at its last message (a rewound session keeps the messages it went back on), across compactions.
pub fn transcript_of(text: &str) -> Vec<Value> {
    let mut by_id: HashMap<String, Value> = HashMap::new();
    let mut leaf = None;
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let Some(id) = v["uuid"].as_str().map(str::to_string) else { continue };
        if (v["type"] == "user" || v["type"] == "assistant") && v["isSidechain"] != true {
            leaf = Some(id.clone());
        }
        by_id.insert(id, v);
    }
    let mut chain = vec![];
    let mut at = leaf;
    while let Some(id) = at.take() {
        let Some(v) = by_id.remove(&id) else { break };
        at = v["parentUuid"].as_str().or(v["logicalParentUuid"].as_str()).map(str::to_string);
        chain.push(v);
    }
    chain.reverse();
    chain
        .into_iter()
        .filter_map(|v| {
            let kind = v["type"].as_str()?;
            let compacted = kind == "system" && v["subtype"] == "compact_boundary";
            if !(kind == "user" || kind == "assistant" || compacted) || v["isSidechain"] == true {
                return None;
            }
            let mut out = json!({ "type": kind, "message": v["message"], "isMeta": v["isMeta"], "isCompactSummary": v["isCompactSummary"] });
            if compacted {
                out["subtype"] = json!("compact_boundary");
            }
            slim(&mut out);
            Some(out)
        })
        .collect()
}

pub fn transcript(a: TranscriptArgs) -> Result<Vec<Value>, String> {
    if !valid_session(&a.session) {
        return Err(format!("not a session id: {}", a.session));
    }
    let path = sessions_dir(&home_dir(), &cwd_of(&a.cwd)).join(format!("{}.jsonl", a.session));
    let text = std::fs::read_to_string(&path).map_err(|e| format!("couldn't read the session: {e}"))?;
    Ok(transcript_of(&text))
}
