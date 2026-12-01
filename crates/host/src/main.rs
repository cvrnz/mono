//! The Neovim plugin's backend: projects (folders on this computer), SQL connections and theme
//! repos, over stdin/stdout with one JSON message per line.

use mono_core::Service;
use mono_host::{sql, theme_repos};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};

#[derive(Default)]
struct Host {
    conns: Mutex<HashMap<String, Arc<Service>>>,
    sql: sql::Sql,
}

static OUT: Mutex<()> = Mutex::new(());

fn send(msg: Value) {
    let _guard = OUT.lock().unwrap();
    let mut out = std::io::stdout().lock();
    let _ = serde_json::to_writer(&mut out, &msg);
    let _ = out.write_all(b"\n");
    let _ = out.flush();
}

fn event(name: &str, params: Value) {
    send(json!({ "event": name, "params": params }));
}

fn args<T: DeserializeOwned>(params: Value) -> Result<T, String> {
    let params = if params.is_null() { json!({}) } else { params };
    serde_json::from_value(params).map_err(|e| format!("bad parameters: {e}"))
}

fn json<T: serde::Serialize>(v: Result<T, String>) -> Result<Value, String> {
    v.and_then(|v| serde_json::to_value(v).map_err(|e| e.to_string()))
}

#[derive(Deserialize)]
struct ConnectArgs {
    conn: String,
    kind: String,
}

#[derive(Deserialize)]
struct ConnArgs {
    conn: String,
}

#[derive(Deserialize)]
struct CallArgs {
    conn: String,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Deserialize)]
struct SqlArgs {
    id: String,
    config: Option<sql::Config>,
    text: Option<String>,
    database: Option<String>,
    schema: Option<String>,
    table: Option<String>,
}

#[derive(Deserialize)]
struct ThemeArgs {
    dir: String,
    repo: String,
}

impl Host {
    fn conn(&self, id: &str) -> Result<Arc<Service>, String> {
        self.conns.lock().unwrap().get(id).cloned().ok_or_else(|| "not connected".to_string())
    }

    fn disconnect(&self, conn: &str) {
            if let Some(c) = self.conns.lock().unwrap().remove(conn) {
            c.close();
        }
    }

    async fn connect(self: &Arc<Self>, a: ConnectArgs) -> Result<Value, String> {
        self.disconnect(&a.conn);
        let id = a.conn.clone();
        let on_event = move |name: &str, params: Value| event("agent", json!({ "conn": id, "event": name, "params": params }));
        if a.kind != "local" {
            return Err("mono-host only opens folders on this computer".into());
        }
        self.conns.lock().unwrap().insert(a.conn, Arc::new(Service::new(Arc::new(on_event))));
        Ok(json!({}))
    }

    async fn call(&self, a: CallArgs) -> Result<Value, String> {
        let s = self.conn(&a.conn)?;
        tokio::task::spawn_blocking(move || s.call(&a.method, a.params)).await.map_err(|e| e.to_string())?
    }

    async fn sql(&self, method: &str, a: SqlArgs) -> Result<Value, String> {
        let need = |v: Option<String>, name: &str| v.ok_or_else(|| format!("bad parameters: missing {name}"));
        match method {
            "connect" => json(self.sql.connect(&a.id, a.config.ok_or("bad parameters: missing config")?).await),
            "query" => json(self.sql.query(&a.id, &need(a.text, "text")?).await),
            "cancel" => json(self.sql.cancel(&a.id).await),
            "databases" => json(self.sql.databases(&a.id).await),
            "objects" => json(self.sql.objects(&a.id, &need(a.database, "database")?).await),
            "columns" => json(self.sql.columns(&a.id, &need(a.database, "database")?, &need(a.schema, "schema")?, &need(a.table, "table")?).await),
            "disconnect" => {
                self.sql.disconnect(&a.id).await;
                Ok(json!({}))
            }
            _ => Err(format!("unknown method sql.{method}")),
        }
    }

    async fn handle(self: Arc<Self>, method: &str, params: Value) -> Result<Value, String> {
        match method {
            "platform" => Ok(json!(match std::env::consts::OS {
                "macos" => "darwin",
                other => other,
            })),
            "connect" => self.connect(args(params)?).await,
            "disconnect" => {
                let a: ConnArgs = args(params)?;
                self.disconnect(&a.conn);
                Ok(json!({}))
            }
            "call" => self.call(args(params)?).await,
            "theme.install" => {
                let a: ThemeArgs = args(params)?;
                theme_repos::install(std::path::Path::new(&a.dir), &a.repo).await.map(|added| json!(added))
            }
            "theme.update" => {
                let a: ThemeArgs = args(params)?;
                theme_repos::update(std::path::Path::new(&a.dir), &a.repo).await.map(|_| json!({}))
            }
            "theme.remove" => {
                let a: ThemeArgs = args(params)?;
                theme_repos::remove(std::path::Path::new(&a.dir), &a.repo).await.map(|_| json!({}))
            }
            m if m.starts_with("sql.") => self.sql(&m[4..], args(params)?).await,
            _ => Err(format!("unknown method {method}")),
        }
    }

    async fn close_all(&self) {
        let all: Vec<_> = self.conns.lock().unwrap().drain().map(|(_, c)| c).collect();
        for c in all {
            c.close();
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), self.sql.close_all()).await;
    }
}

#[tokio::main]
async fn main() {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let host = Arc::new(Host::default());
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(req) = serde_json::from_str::<Value>(&line) else { continue };
        let host = host.clone();
        tokio::spawn(async move {
            let id = req["id"].clone();
            let method = req["method"].as_str().unwrap_or("").to_string();
            match host.handle(&method, req["params"].clone()).await {
                Ok(result) => send(json!({ "id": id, "result": result })),
                Err(error) => send(json!({ "id": id, "error": error })),
            }
        });
    }
    host.close_all().await;
}
