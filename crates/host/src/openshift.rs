//! Containers of OpenShift pods, through `oc` (or `kubectl`, which takes the same commands used here).

use crate::docker::run;
use serde::Serialize;
use serde_json::Value;
use std::path::Path;

/// Whether a program path is `oc` or `kubectl` rather than `docker`, for its error messages.
pub fn is_oc(program: &str) -> bool {
    let name = Path::new(program).file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    name == "oc" || name.starts_with("oc.") || name.starts_with("kubectl")
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Container {
    pub pod: String,
    pub container: String,
    pub image: String,
    pub status: String,
    /// The Deployment, DeploymentConfig or StatefulSet the pod belongs to, which outlives the pod.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workload: Option<String>,
    /// How many containers the pod runs (besides init containers).
    pub siblings: usize,
}

#[derive(Serialize, Debug)]
pub struct Pods {
    pub namespace: String,
    pub containers: Vec<Container>,
}

/// The project `oc project` last switched to (the current context's namespace).
pub async fn current_namespace(oc: &str) -> Result<String, String> {
    let out = run(oc, &["config", "view", "--minify", "-o", "jsonpath={..namespace}"]).await.map_err(|e| {
        if e.contains("couldn't find") { e } else { format!("{e} (log in with oc login first)") }
    })?;
    let ns = out.trim();
    Ok(if ns.is_empty() { "default".into() } else { ns.into() })
}

fn workload(pod: &Value) -> Option<String> {
    let meta = &pod["metadata"];
    let label = |k: &str| meta["labels"][k].as_str().filter(|s| !s.is_empty());
    if let Some(dc) = label("deploymentconfig") {
        return Some(dc.into());
    }
    let owner = meta["ownerReferences"].as_array()?.iter().find(|o| o["controller"] == Value::Bool(true))?;
    let (kind, name) = (owner["kind"].as_str()?, owner["name"].as_str()?);
    match (kind, label("pod-template-hash")) {
        ("ReplicaSet", Some(hash)) => Some(name.strip_suffix(&format!("-{hash}")).unwrap_or(name).into()),
        ("ReplicaSet" | "StatefulSet" | "DaemonSet" | "ReplicationController", _) => Some(name.into()),
        _ => None,
    }
}

/// The running containers in a `oc get pods -o json` listing.
fn parse(list: &Value) -> Vec<Container> {
    let mut out = vec![];
    for pod in list["items"].as_array().into_iter().flatten() {
        if pod["status"]["phase"] != "Running" || !pod["metadata"]["deletionTimestamp"].is_null() {
            continue;
        }
        let name = pod["metadata"]["name"].as_str().unwrap_or("").to_string();
        let specs = pod["spec"]["containers"].as_array().cloned().unwrap_or_default();
        let statuses = pod["status"]["containerStatuses"].as_array().cloned().unwrap_or_default();
        let workload = workload(pod);
        for spec in &specs {
            let cname = spec["name"].as_str().unwrap_or("");
            let Some(st) = statuses.iter().find(|s| s["name"] == cname) else { continue };
            if st["state"]["running"].is_null() {
                continue;
            }
            let restarts = st["restartCount"].as_u64().unwrap_or(0);
            let ready = if st["ready"] == Value::Bool(true) { "ready" } else { "not ready" };
            let status = match restarts {
                0 => format!("Running, {ready}"),
                1 => format!("Running, {ready}, 1 restart"),
                n => format!("Running, {ready}, {n} restarts"),
            };
            out.push(Container {
                pod: name.clone(),
                container: cname.into(),
                image: spec["image"].as_str().unwrap_or("").into(),
                status,
                workload: workload.clone(),
                siblings: specs.len(),
            });
        }
    }
    out.sort_by(|a, b| a.workload.cmp(&b.workload).then(a.pod.cmp(&b.pod)).then(a.container.cmp(&b.container)));
    out
}

/// The running containers of the pods in a project (the current one if `namespace` is empty).
pub async fn pods(oc: &str, namespace: Option<&str>) -> Result<Pods, String> {
    let namespace = match namespace.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => n.to_string(),
        None => current_namespace(oc).await?,
    };
    let out = run(oc, &["get", "pods", "-n", &namespace, "-o", "json"]).await?;
    let list: Value = serde_json::from_str(&out).map_err(|e| format!("couldn't read the pods: {e}"))?;
    Ok(Pods { namespace, containers: parse(&list) })
}

/// The pod to connect to: `pod` if it's still running, or else another running pod of the same
/// workload (pods are replaced, and renamed, on every rollout).
pub async fn find(oc: &str, namespace: &str, pod: &str, container: &str, workload: Option<&str>) -> Result<String, String> {
    let list = pods(oc, Some(namespace)).await?.containers;
    if list.iter().any(|c| c.pod == pod && c.container == container) {
        return Ok(pod.into());
    }
    if let Some(w) = workload {
        if let Some(c) = list.iter().find(|c| c.workload.as_deref() == Some(w) && c.container == container) {
            return Ok(c.pod.clone());
        }
        return Err(format!("No pod of {w} in {namespace} is running {container}. Start one, then try again."));
    }
    Err(format!("The pod {pod} in {namespace} isn't running. Start it, then try again."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pod(name: &str, labels: Value, owner: Option<(&str, &str)>, running: bool) -> Value {
        json!({
            "metadata": {
                "name": name,
                "labels": labels,
                "ownerReferences": owner.map(|(k, n)| vec![json!({ "kind": k, "name": n, "controller": true })]).unwrap_or_default(),
            },
            "spec": { "containers": [{ "name": "app", "image": "img:1" }, { "name": "proxy", "image": "envoy" }] },
            "status": {
                "phase": "Running",
                "containerStatuses": [
                    { "name": "app", "ready": true, "restartCount": 2, "state": if running { json!({ "running": {} }) } else { json!({ "waiting": { "reason": "CrashLoopBackOff" } }) } },
                    { "name": "proxy", "ready": false, "restartCount": 0, "state": { "running": {} } },
                ],
            },
        })
    }

    #[test]
    fn lists_running_containers_with_their_workload() {
        let list = json!({ "items": [
            pod("web-7d9f-abcde", json!({ "pod-template-hash": "7d9f" }), Some(("ReplicaSet", "web-7d9f")), true),
            pod("api-3-xyz", json!({ "deploymentconfig": "api", "deployment": "api-3" }), Some(("ReplicationController", "api-3")), false),
            pod("db-0", json!({}), Some(("StatefulSet", "db")), true),
            pod("lone", json!({}), None, true),
        ]});
        let got: Vec<_> = parse(&list).into_iter().map(|c| (c.pod, c.container, c.workload)).collect();
        let w = |s: &str| Some(s.to_string());
        assert_eq!(
            got,
            vec![
                ("lone".into(), "app".into(), None),
                ("lone".into(), "proxy".into(), None),
                ("api-3-xyz".into(), "proxy".into(), w("api")),
                ("db-0".into(), "app".into(), w("db")),
                ("db-0".into(), "proxy".into(), w("db")),
                ("web-7d9f-abcde".into(), "app".into(), w("web")),
                ("web-7d9f-abcde".into(), "proxy".into(), w("web")),
            ]
        );
        let web = parse(&list).into_iter().find(|c| c.pod.starts_with("web") && c.container == "app").unwrap();
        assert_eq!(web.status, "Running, ready, 2 restarts");
        assert_eq!(web.siblings, 2);
    }

    #[test]
    fn skips_pods_that_are_stopping_or_done() {
        let mut stopping = pod("a", json!({}), None, true);
        stopping["metadata"]["deletionTimestamp"] = json!("2026-01-01T00:00:00Z");
        let mut done = pod("b", json!({}), None, true);
        done["status"]["phase"] = json!("Succeeded");
        assert!(parse(&json!({ "items": [stopping, done] })).is_empty());
    }

    #[test]
    fn tells_oc_from_docker() {
        assert!(is_oc("oc") && is_oc("/usr/local/bin/oc") && is_oc("kubectl") && is_oc("oc.exe"));
        assert!(!is_oc("docker") && !is_oc("/opt/bin/podman"));
    }
}
