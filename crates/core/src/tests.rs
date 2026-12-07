use crate::Service;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde_json::{json, Value};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Events = Arc<Mutex<Vec<(String, Value)>>>;

fn service() -> (Service, Events) {
    let events: Events = Default::default();
    let sink = events.clone();
    (Service::new(Arc::new(move |e: &str, p: Value| sink.lock().unwrap().push((e.to_string(), p)))), events)
}

fn dir() -> (tempfile::TempDir, String) {
    let d = tempfile::tempdir().unwrap();
    let p = std::fs::canonicalize(d.path()).unwrap().to_string_lossy().into_owned();
    (d, p)
}

#[test]
fn files_create_write_read_list_rename_stat() {
    let (s, _) = service();
    let (_d, w) = dir();
    s.call("fs.create", json!({ "path": format!("{w}/sub"), "dir": true })).unwrap();
    s.call("fs.write", json!({ "path": format!("{w}/sub/a.txt"), "content": "héllo\n" })).unwrap();
    assert_eq!(
        s.call("fs.read", json!({ "path": format!("{w}/sub/a.txt") })).unwrap(),
        json!({ "content": "héllo\n", "binary": false, "tooLarge": false, "size": 7 })
    );
    let e = s.call("fs.create", json!({ "path": format!("{w}/sub/a.txt") })).unwrap_err();
    assert!(e.contains("a.txt already exists"), "{e}");
    std::fs::write(format!("{w}/Z.bin"), [1u8, 0, 2]).unwrap();
    assert_eq!(s.call("fs.read", json!({ "path": format!("{w}/Z.bin") })).unwrap()["binary"], json!(true));
    assert_eq!(s.call("fs.readBytes", json!({ "path": format!("{w}/Z.bin") })).unwrap(), json!({ "data": B64.encode([1u8, 0, 2]), "tooLarge": false, "size": 3 }));
    let list = s.call("fs.list", json!({ "path": w })).unwrap();
    let names: Vec<&str> = list.as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["sub", "Z.bin"]);
    s.call("fs.rename", json!({ "from": format!("{w}/sub/a.txt"), "to": format!("{w}/new/b.txt") })).unwrap();
    assert_eq!(s.call("fs.stat", json!({ "path": format!("{w}/new/b.txt") })).unwrap(), json!({ "exists": true, "dir": false }));
    assert_eq!(s.call("fs.stat", json!({ "path": format!("{w}/sub/a.txt") })).unwrap(), json!({ "exists": false, "dir": false }));
}

#[test]
fn copy_copies_folders_and_refuses_overwrites() {
    let (s, _) = service();
    let (_d, w) = dir();
    s.call("fs.write", json!({ "path": format!("{w}/a/b/c.txt"), "content": "hi" })).unwrap();
    s.call("fs.copy", json!({ "from": format!("{w}/a"), "to": format!("{w}/a copy") })).unwrap();
    assert_eq!(s.call("fs.read", json!({ "path": format!("{w}/a copy/b/c.txt") })).unwrap()["content"], json!("hi"));
    assert_eq!(s.call("fs.read", json!({ "path": format!("{w}/a/b/c.txt") })).unwrap()["content"], json!("hi"));
    let e = s.call("fs.copy", json!({ "from": format!("{w}/a"), "to": format!("{w}/a copy") })).unwrap_err();
    assert!(e.contains("already exists"), "{e}");
    let e = s.call("fs.copy", json!({ "from": format!("{w}/a"), "to": format!("{w}/a/b/a") })).unwrap_err();
    assert!(e.contains("into itself"), "{e}");
}

#[test]
fn delete_refuses_roots_and_relative_paths() {
    let (s, _) = service();
    let (_d, w) = dir();
    assert!(s.call("fs.delete", json!({ "path": "relative" })).unwrap_err().contains("refusing"));
    assert!(s.call("fs.delete", json!({ "path": "/" })).unwrap_err().contains("refusing"));
    assert!(s.call("fs.delete", json!({ "path": "/tmp/.." })).unwrap_err().contains("refusing"));
    s.call("fs.create", json!({ "path": format!("{w}/new/x"), "dir": true })).unwrap();
    s.call("fs.delete", json!({ "path": format!("{w}/new") })).unwrap();
    assert_eq!(s.call("fs.stat", json!({ "path": format!("{w}/new") })).unwrap()["exists"], json!(false));
}

#[test]
fn write_keeps_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let (s, _) = service();
    let (_d, w) = dir();
    let f = format!("{w}/run.sh");
    std::fs::write(&f, "a").unwrap();
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
    s.call("fs.write", json!({ "path": f, "content": "b" })).unwrap();
    assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o755);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "b");
}

#[test]
fn search_and_source_control_in_a_repo() {
    let (s, _) = service();
    let (_d, w) = dir();
    let repo = format!("{w}/repo");
    let git = |args: &[&str]| assert!(Command::new("git").arg("-C").arg(&repo).args(args).output().unwrap().status.success());
    assert!(Command::new("git").args(["init", "-q", &repo]).status().unwrap().success());
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "t"]);
    std::fs::write(format!("{repo}/.gitignore"), "ignored.txt\n").unwrap();
    std::fs::write(format!("{repo}/one.txt"), "alpha\nNeedle here\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "first"]);
    std::fs::write(format!("{repo}/one.txt"), "alpha\nneedle changed\n").unwrap();
    std::fs::write(format!("{repo}/two.txt"), "xx needle\n").unwrap();
    std::fs::write(format!("{repo}/ignored.txt"), "needle\n").unwrap();

    let files = s.call("fs.files", json!({ "root": repo })).unwrap();
    let mut names: Vec<String> = serde_json::from_value(files["files"].clone()).unwrap();
    names.sort();
    assert_eq!(names, [".gitignore", "one.txt", "two.txt"]);
    let listed = s.call("fs.list", json!({ "path": repo })).unwrap();
    let ignored: Vec<&str> = listed.as_array().unwrap().iter().filter(|e| e["ignored"] == true).map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(ignored, ["ignored.txt"]);
    let grep = s.call("fs.grep", json!({ "root": repo, "query": "needle" })).unwrap();
    let found: Vec<(String, u64, u64)> = grep["matches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["path"].as_str().unwrap().to_string(), m["line"].as_u64().unwrap(), m["col"].as_u64().unwrap()))
        .collect();
    assert_eq!(found, [("one.txt".to_string(), 2, 1), ("two.txt".to_string(), 1, 4)]);
    assert_eq!(s.call("fs.grep", json!({ "root": repo, "query": "Needle" })).unwrap()["matches"].as_array().unwrap().len(), 0);
    let count = |q: Value| s.call("fs.grep", q).unwrap()["matches"].as_array().unwrap().len();
    assert_eq!(count(json!({ "root": repo, "query": "Needle", "case": false })), 2);
    assert_eq!(count(json!({ "root": repo, "query": "needle", "case": true })), 2);
    assert_eq!(count(json!({ "root": repo, "query": "needl", "word": true })), 0);
    assert_eq!(count(json!({ "root": repo, "query": "^xx\\s+ne+dle$", "regex": true })), 1);
    assert_eq!(s.call("fs.grep", json!({ "root": repo, "query": "needle" })).unwrap()["matches"][0]["len"], json!(6));

    let repos = s.call("scm.repos", json!({ "roots": [w] })).unwrap();
    let info = &repos[0];
    assert_eq!(info["name"], json!("repo"));
    assert_eq!(info["count"], json!(2));
    assert_eq!(info["action"], Value::Null);
    let log = s.call("scm.log", json!({ "repo": info["path"] })).unwrap();
    assert_eq!(log.as_array().unwrap().len(), 1);
    assert_eq!(log[0]["subject"], json!("first"));
    let shown = s.call("scm.show", json!({ "repo": info["path"], "hash": log[0]["hash"] })).unwrap();
    assert!(shown["text"].as_str().unwrap().contains("first"));
    assert!(s.call("scm.show", json!({ "repo": info["path"], "hash": "--output=x" })).is_err());
    let changes = s.call("scm.changes", json!({ "repo": info["path"] })).unwrap();
    assert_eq!(changes, json!([{ "status": "M", "path": "one.txt" }, { "status": "U", "path": "two.txt" }]));
    let v = s.call("scm.versions", json!({ "repo": info["path"], "change": changes[0] })).unwrap();
    assert_eq!(v["old"]["content"], json!("alpha\nNeedle here\n"));
    assert_eq!(v["new"]["content"], json!("alpha\nneedle changed\n"));
}

#[test]
fn a_terminal_runs_a_command_and_reports_its_exit() {
    let (s, events) = service();
    let (_d, w) = dir();
    let opened = s.call("term.open", json!({ "cols": 80, "rows": 24, "cwd": w })).unwrap();
    let id = opened["id"].as_str().unwrap().to_string();
    s.call("term.resize", json!({ "id": id, "cols": 100, "rows": 30 })).unwrap();
    s.call("term.input", json!({ "id": id, "data": B64.encode("echo mo$(echo no)\rexit\r") })).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !events.lock().unwrap().iter().any(|(e, p)| e == "term.exit" && p["id"] == json!(id)) {
        assert!(Instant::now() < deadline, "the shell didn't exit");
        std::thread::sleep(Duration::from_millis(50));
    }
    let output: Vec<u8> = events
        .lock()
        .unwrap()
        .iter()
        .filter(|(e, p)| e == "term.data" && p["id"] == json!(id))
        .flat_map(|(_, p)| B64.decode(p["data"].as_str().unwrap()).unwrap())
        .collect();
    assert!(String::from_utf8_lossy(&output).contains("mono"));
    assert!(s.call("term.input", json!({ "id": id, "data": "" })).unwrap_err().contains("no terminal"));
}

#[test]
fn repos_are_found_to_the_chosen_depth() {
    let (s, _) = service();
    let (_d, w) = dir();
    for repo in ["a", "x/y/z/deep", "x/y/z/deep/inner", ".hidden/r", "node_modules/r", "Library/r", "five/b/c/d/e"] {
        std::fs::create_dir_all(format!("{w}/{repo}/.git")).unwrap();
    }
    let names = |depth: Value| -> Vec<String> {
        let list = s.call("scm.repos", json!({ "roots": [w], "depth": depth })).unwrap();
        list.as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(names(Value::Null), ["a", "x/y/z/deep"]);
    assert_eq!(names(json!(5)), ["a", "five/b/c/d/e", "x/y/z/deep", "x/y/z/deep/inner"]);
    assert_eq!(names(json!(1)), ["a"]);
}

fn wait_for(events: &Events, what: &str, pick: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some((_, p)) = events.lock().unwrap().iter().find(|(e, p)| e == what && pick(p)) {
            return p.clone();
        }
        assert!(Instant::now() < deadline, "no {what} event");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_terminal_can_run_one_command() {
    let (s, events) = service();
    let (_d, w) = dir();
    let opened = s.call("term.open", json!({ "cols": 80, "rows": 24, "cwd": w, "command": "echo do$(echo ne); exit 3" })).unwrap();
    let id = opened["id"].clone();
    let exit = wait_for(&events, "term.exit", |p| p["id"] == id);
    assert_eq!(exit["code"], json!(3));
    let output: Vec<u8> = events
        .lock()
        .unwrap()
        .iter()
        .filter(|(e, p)| e == "term.data" && p["id"] == id)
        .flat_map(|(_, p)| B64.decode(p["data"].as_str().unwrap()).unwrap())
        .collect();
    assert!(String::from_utf8_lossy(&output).contains("done"));
}

#[test]
fn a_terminal_names_the_process_running_in_it() {
    let (s, events) = service();
    let (_d, w) = dir();
    let opened = s.call("term.open", json!({ "cols": 80, "rows": 24, "cwd": w })).unwrap();
    let id = opened["id"].clone();
    s.call("term.input", json!({ "id": id, "data": B64.encode("sleep 5\r") })).unwrap();
    wait_for(&events, "term.proc", |p| p["id"] == id && p["name"] == json!("sleep"));
    s.call("term.close", json!({ "id": id })).unwrap();
}

#[test]
fn a_terminal_reports_the_folder_its_shell_is_in() {
    let (s, events) = service();
    let (_d, w) = dir();
    std::fs::create_dir(format!("{w}/sub")).unwrap();
    let opened = s.call("term.open", json!({ "cols": 80, "rows": 24, "cwd": w })).unwrap();
    let id = opened["id"].clone();
    wait_for(&events, "term.cwd", |p| p["id"] == id && p["cwd"] == json!(w));
    s.call("term.input", json!({ "id": id, "data": B64.encode("cd sub\r") })).unwrap();
    let sub = format!("{w}/sub");
    wait_for(&events, "term.cwd", |p| p["id"] == id && p["cwd"] == json!(sub));
    s.call("term.close", json!({ "id": id })).unwrap();
}

#[test]
fn watched_folders_report_changes() {
    let (s, events) = service();
    let (_d, w) = dir();
    std::fs::create_dir(format!("{w}/sub")).unwrap();
    s.call("fs.watch", json!({ "paths": [w, format!("{w}/sub")] })).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    std::fs::write(format!("{w}/sub/new.txt"), "x").unwrap();
    let sub = format!("{w}/sub");
    wait_for(&events, "fs.changed", |p| p["dirs"].as_array().unwrap().iter().any(|d| d == &json!(sub)));
    s.call("fs.watch", json!({ "paths": [] })).unwrap();
}

#[test]
fn claude_sessions_dir_dashes_everything_but_letters_and_digits() {
    let home = std::path::Path::new("/Users/me");
    assert_eq!(crate::claude::sessions_dir(home, "/Users/me/.claude"), home.join(".claude/projects/-Users-me--claude"));
    assert_eq!(crate::claude::sessions_dir(home, "/a/my_app-2"), home.join(".claude/projects/-a-my-app-2"));
}

#[test]
fn claude_session_title_prefers_its_name_then_claudes_then_the_first_prompt() {
    let (_d, w) = dir();
    let path = std::path::Path::new(&w).join("s.jsonl");
    let prompt = json!({ "type": "user", "uuid": "1", "message": { "role": "user", "content": "Fix the   build\nplease" } });
    let meta = json!({ "type": "user", "uuid": "0", "isMeta": true, "message": { "role": "user", "content": "<command-name>/clear</command-name>" } });
    let write = |lines: &[Value]| std::fs::write(&path, lines.iter().map(|l| l.to_string() + "\n").collect::<String>()).unwrap();
    write(&[meta.clone()]);
    assert_eq!(crate::claude::session_title(&path), None);
    write(&[meta.clone(), prompt.clone()]);
    assert_eq!(crate::claude::session_title(&path).as_deref(), Some("Fix the build please"));
    write(&[prompt.clone(), json!({ "type": "ai-title", "aiTitle": "Old" }), json!({ "type": "ai-title", "aiTitle": "Build fix" })]);
    assert_eq!(crate::claude::session_title(&path).as_deref(), Some("Build fix"));
    write(&[prompt, json!({ "type": "custom-title", "customTitle": "Mine" }), json!({ "type": "ai-title", "aiTitle": "Build fix" })]);
    assert_eq!(crate::claude::session_title(&path).as_deref(), Some("Mine"));
}

#[test]
fn claude_transcript_follows_the_last_branch_across_compactions() {
    let line = |v: Value| v.to_string() + "\n";
    let text = [
        line(json!({ "type": "user", "uuid": "a", "parentUuid": null, "message": { "role": "user", "content": "one" } })),
        line(json!({ "type": "assistant", "uuid": "b", "parentUuid": "a", "message": { "role": "assistant", "content": [{ "type": "text", "text": "rewound" }] } })),
        line(json!({ "type": "assistant", "uuid": "c", "parentUuid": "a", "message": { "role": "assistant", "content": [{ "type": "text", "text": "kept" }] } })),
        line(json!({ "type": "ai-title", "aiTitle": "x" })),
        line(json!({ "type": "system", "subtype": "compact_boundary", "uuid": "d", "parentUuid": null, "logicalParentUuid": "c" })),
        line(json!({ "type": "user", "uuid": "e", "parentUuid": "d", "isCompactSummary": true, "message": { "role": "user", "content": "summary" } })),
        line(json!({ "type": "assistant", "uuid": "s", "parentUuid": "e", "isSidechain": true, "message": { "role": "assistant", "content": "agent" } })),
        line(json!({ "type": "user", "uuid": "f", "parentUuid": "e", "message": { "role": "user", "content": "x".repeat(30_000) } })),
    ]
    .concat();
    let t = crate::claude::transcript_of(&text);
    let kinds: Vec<&str> = t.iter().map(|v| v["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["user", "assistant", "system", "user", "user"]);
    assert_eq!(t[1]["message"]["content"][0]["text"], "kept");
    assert_eq!(t[3]["isCompactSummary"], true);
    assert!(t[4]["message"]["content"].as_str().unwrap().len() < 20_010);
}
