// SPDX-License-Identifier: GPL-3.0-only
//! Scheduled backup jobs (BackupJobs.kt): GET /cluster/backup (Sys.Audit on /), editing with
//! PUT /cluster/backup/{id} (Sys.Modify on / and Datastore.Allocate on the job's storage), and "Run now"
//! with POST /nodes/{node}/vzdump and the job's own options, as the web UI does.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::Value;

use super::{Form, Pve, PveError, J, seg, tasks};

pub const PRIV_MODIFY: &str = "Sys.Modify";
pub const PRIV_STORAGE: &str = "Datastore.Allocate";
pub const MODES: [&str; 3] = ["snapshot", "suspend", "stop"];
pub const COMPRESSIONS: [&str; 4] = ["zstd", "gzip", "lzo", "0"];

/// vzdump options a job can carry ("Run now" passes them on). Scheduling fields are left out, as in
/// the web UI; job-id is root-only.
const VZDUMP_OPTIONS: [&str; 29] = [
    "vmid", "all", "stdexcludes", "compress", "pigz", "zstd", "quiet", "mode", "exclude", "exclude-path", "mailto", "mailnotification",
    "notification-mode", "tmpdir", "dumpdir", "script", "storage", "bwlimit", "ionice", "performance", "fleecing", "lockwait", "stopwait",
    "prune-backups", "remove", "pool", "notes-template", "protected", "pbs-change-detection-mode",
];

/// A list of paths is kept NUL-separated and sent as one field per entry.
const LIST_SEPARATOR: char = '\u{0}';

/// Which guests a job covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    All,
    AllExcept(Vec<String>),
    Guests(Vec<String>),
    Pool(String),
}

#[derive(Clone, Debug)]
pub struct BackupJob {
    pub id: String,
    pub enabled: bool,
    pub schedule: String,
    /// Seconds since the epoch, when Proxmox could compute it (enabled jobs only).
    pub next_run: Option<i64>,
    pub storage: String,
    /// The node the job is limited to, or None for every node.
    pub node: Option<String>,
    pub selection: Selection,
    pub mode: String,
    pub comment: String,
    /// The job's options, sent as they are to vzdump for "Run now".
    pub options: BTreeMap<String, String>,
}

impl BackupJob {
    /// Compression as vzdump names it; "0" when unset. "1" is the old name for lzo.
    pub fn compress(&self) -> String {
        match self.options.get("compress").map(String::as_str) {
            Some("1") => "lzo".into(),
            Some(c) => c.into(),
            None => "0".into(),
        }
    }
    pub fn title(&self) -> String {
        if self.comment.trim().is_empty() { self.id.clone() } else { self.comment.clone() }
    }
}

/// What the job editor can change.
#[derive(Clone, Debug)]
pub struct JobEdit {
    pub enabled: bool,
    pub schedule: String,
    pub comment: String,
    pub mode: String,
    pub compress: String,
    pub selection: Selection,
}

impl JobEdit {
    pub fn from(job: &BackupJob) -> Self {
        JobEdit {
            enabled: job.enabled,
            schedule: job.schedule.clone(),
            comment: job.comment.clone(),
            mode: if job.mode.is_empty() { "snapshot".into() } else { job.mode.clone() },
            compress: job.compress(),
            selection: job.selection.clone(),
        }
    }
}

/// The newest vzdump task that looks like a run of a job.
#[derive(Clone, Debug)]
pub struct JobRun {
    pub start: i64,
    pub end: i64,
    pub status: String,
}

impl JobRun {
    pub fn running(&self) -> bool {
        self.end == 0 && (self.status.is_empty() || self.status == "RUNNING")
    }
    pub fn ok(&self) -> bool {
        self.status == "OK"
    }
    pub fn warnings(&self) -> bool {
        self.status.starts_with("WARNINGS")
    }
}

fn ids(s: &str) -> Vec<String> {
    s.split([',', ' ', ';']).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

pub fn parse(data: &Value) -> Vec<BackupJob> {
    let mut l: Vec<BackupJob> = data
        .items()
        .iter()
        .filter_map(|o| {
            let id = o.s("id")?;
            let vmids = ids(&o.s("vmid").unwrap_or_default());
            let exclude = ids(&o.s("exclude").unwrap_or_default());
            let all = o.s("all").is_some_and(|a| a == "1" || a == "true");
            let pool = o.s("pool").filter(|p| !p.trim().is_empty());
            let selection = match pool {
                Some(p) => Selection::Pool(p),
                None if all && !exclude.is_empty() => Selection::AllExcept(exclude),
                None if all => Selection::All,
                None => Selection::Guests(vmids),
            };
            let schedule = o.s("schedule").unwrap_or_else(|| [o.s("dow"), o.s("starttime")].into_iter().flatten().collect::<Vec<_>>().join(" "));
            Some(BackupJob {
                id,
                enabled: o.s("enabled").map(|e| e != "0" && e != "false").unwrap_or(true),
                schedule,
                next_run: o.i("next-run"),
                storage: o.s("storage").unwrap_or_default(),
                node: o.s("node").filter(|n| !n.trim().is_empty()),
                selection,
                mode: o.s("mode").unwrap_or_default(),
                comment: o.s("comment").unwrap_or_default().trim().to_string(),
                options: options_from(o),
            })
        })
        .collect();
    l.sort_by(|a, b| a.id.cmp(&b.id));
    l
}

/// The job's vzdump options as form values; nested ones (performance, prune-backups…) as "k=v,k=v".
fn options_from(o: &Value) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    let Value::Object(map) = o else { return m };
    for (k, v) in map {
        if !VZDUMP_OPTIONS.contains(&k.as_str()) {
            continue;
        }
        let text = match v {
            Value::Object(inner) => inner.iter().map(|(a, b)| format!("{a}={}", b.as_str().map(str::to_string).unwrap_or_else(|| b.to_string()))).collect::<Vec<_>>().join(","),
            Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(str::to_string).or_else(|| x.as_i64().map(|n| n.to_string()))).collect::<Vec<_>>().join(&LIST_SEPARATOR.to_string()),
            Value::Bool(b) => if *b { "1".into() } else { "0".into() },
            Value::Number(n) => n.to_string(),
            Value::String(s) => match s.as_str() {
                "true" => "1".into(),
                "false" => "0".into(),
                _ => s.clone(),
            },
            Value::Null => continue,
        };
        if !text.is_empty() && text != "null" {
            m.insert(k.clone(), text);
        }
    }
    m
}

pub async fn list(pve: &Pve) -> Result<Vec<BackupJob>, PveError> {
    Ok(parse(&pve.get("/cluster/backup").await?))
}

/// The form fields that turn `job` into `edit`: only what changed, plus whether the job is on. Proxmox
/// clears the other ways of choosing guests itself when "vmid" or "all" is sent, except the exclude
/// list, which has to be deleted when a job goes from "all except" to "all".
pub fn update_params(job: &BackupJob, edit: &JobEdit) -> Form {
    let mut f: Form = vec![("enabled".into(), if edit.enabled { "1" } else { "0" }.into())];
    let mut delete = vec![];
    let schedule = edit.schedule.trim();
    if !schedule.is_empty() && schedule != job.schedule {
        f.push(("schedule".into(), schedule.into()));
    }
    let comment = edit.comment.trim();
    if comment != job.comment {
        if comment.is_empty() {
            delete.push("comment");
        } else {
            f.push(("comment".into(), comment.into()));
        }
    }
    let old_mode = if job.mode.is_empty() { "snapshot" } else { job.mode.as_str() };
    if edit.mode != old_mode {
        f.push(("mode".into(), edit.mode.clone()));
    }
    if edit.compress != job.compress() {
        f.push(("compress".into(), edit.compress.clone()));
    }
    if edit.selection != job.selection {
        match &edit.selection {
            Selection::All => {
                f.push(("all".into(), "1".into()));
                if matches!(job.selection, Selection::AllExcept(_)) {
                    delete.push("exclude");
                }
            }
            Selection::AllExcept(v) => {
                f.push(("all".into(), "1".into()));
                f.push(("exclude".into(), v.join(",")));
            }
            Selection::Guests(v) => f.push(("vmid".into(), v.join(","))),
            // A pool is chosen in the web interface; the editor leaves pool jobs' guests alone.
            Selection::Pool(_) => {}
        }
    }
    if !delete.is_empty() {
        f.push(("delete".into(), delete.join(",")));
    }
    f
}

pub async fn update(pve: &Pve, job: &BackupJob, edit: &JobEdit) -> Result<(), PveError> {
    pve.put(&format!("/cluster/backup/{}", seg(&job.id)), update_params(job, edit)).await.map(|_| ())
}

/// A job's options as form fields; a list is the same field once per entry.
pub fn run_fields(options: &BTreeMap<String, String>) -> Form {
    options.iter().flat_map(|(k, v)| v.split(LIST_SEPARATOR).filter(|x| !x.is_empty()).map(move |x| (k.clone(), x.to_string()))).collect()
}

/// Starts `job` now on `nodes` (its own node when it has one). Returns the UPIDs started.
pub async fn run_now(pve: &Pve, job: &BackupJob, nodes: &[String]) -> Result<Vec<String>, PveError> {
    let targets: Vec<String> = match &job.node {
        Some(n) => vec![n.clone()],
        None => nodes.to_vec(),
    };
    let fields = run_fields(&job.options);
    let mut out = vec![];
    for n in targets {
        let v = pve.post(&format!("/nodes/{}/vzdump", seg(&n)), fields.clone()).await?;
        if let Some(u) = tasks::is_upid(&v) {
            out.push(u);
        }
    }
    Ok(out)
}

/// What a logged vzdump command line backs up, and where to.
#[derive(Debug, PartialEq, Eq)]
pub struct Command {
    pub vmids: BTreeSet<String>,
    pub all: bool,
    pub pool: Option<String>,
    pub storage: Option<String>,
}

pub fn parse_command(line: &str) -> Option<Command> {
    let cmd = line.split_once("starting new backup job:")?.1.trim();
    let rest = cmd.strip_prefix("vzdump")?;
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let mut c = Command { vmids: BTreeSet::new(), all: false, pool: None, storage: None };
    let mut i = 0;
    while i < tokens.len() {
        let t = tokens[i];
        if let Some(key) = t.strip_prefix("--") {
            let value = tokens.get(i + 1).filter(|v| !v.starts_with("--")).map(|v| v.trim_matches('\'').to_string());
            match key {
                "all" => c.all = value.as_deref() != Some("0"),
                "pool" => c.pool = value.clone(),
                "storage" => c.storage = value.clone(),
                _ => {}
            }
            i += if value.is_some() { 2 } else { 1 };
        } else {
            if !t.is_empty() && t.chars().all(|ch| ch.is_ascii_digit()) {
                c.vmids.insert(t.to_string());
            }
            i += 1;
        }
    }
    Some(c)
}

fn matches(job: &BackupJob, cmd: &Command) -> bool {
    if !job.storage.is_empty() && cmd.storage.as_ref().is_some_and(|s| *s != job.storage) {
        return false;
    }
    match &job.selection {
        Selection::All | Selection::AllExcept(_) => cmd.all,
        Selection::Pool(p) => cmd.pool.as_deref() == Some(p.as_str()),
        Selection::Guests(v) => !cmd.all && cmd.vmids == v.iter().cloned().collect::<BTreeSet<_>>(),
    }
}

/// Last run of each job. Proxmox doesn't link tasks to jobs, so this matches the newest vzdump tasks
/// by the command line they log first: same guests and same storage.
pub async fn last_runs(pve: &Pve, nodes: &[String], jobs: &[BackupJob]) -> HashMap<String, JobRun> {
    let mut found = HashMap::new();
    if jobs.is_empty() {
        return found;
    }
    let lists = futures_util::future::join_all(nodes.iter().map(|n| {
        let pve = pve.clone();
        let n = n.clone();
        async move {
            let v = pve.get_q(&format!("/nodes/{}/tasks", seg(&n)), &[("typefilter", "vzdump"), ("limit", "25")]).await.unwrap_or(Value::Null);
            v.items().iter().map(|t| (n.clone(), t.clone())).collect::<Vec<_>>()
        }
    }))
    .await;
    let mut all: Vec<(String, Value)> = lists.into_iter().flatten().collect();
    all.sort_by_key(|(_, t)| -t.i("starttime").unwrap_or(0));
    all.truncate(30);
    for (_node, t) in all {
        if found.len() == jobs.len() {
            break;
        }
        let Some(upid) = t.s("upid") else { continue };
        let Ok(log) = tasks::log(pve, &upid, 0, 5).await else { continue };
        let Some(line) = log.into_iter().map(|x| x.1).find(|l| l.contains("starting new backup job:")) else { continue };
        let Some(cmd) = parse_command(&line) else { continue };
        let Some(job) = jobs.iter().find(|j| !found.contains_key(&j.id) && matches(j, &cmd)) else { continue };
        found.insert(job.id.clone(), JobRun { start: t.i("starttime").unwrap_or(0), end: t.i("endtime").unwrap_or(0), status: t.s("status").unwrap_or_default() });
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line() {
        let c = parse_command("INFO: starting new backup job: vzdump 100 101 --storage pbs --mode snapshot --quiet 1").unwrap();
        assert_eq!(c.vmids.len(), 2);
        assert_eq!(c.storage.as_deref(), Some("pbs"));
        assert!(!c.all);
        let c = parse_command("starting new backup job: vzdump --all 1 --exclude 105 --storage local").unwrap();
        assert!(c.all);
    }

    #[test]
    fn edit_all_except_to_all_deletes_exclude() {
        let job = parse(&serde_json::json!([{"id":"backup-1","all":1,"exclude":"105","schedule":"21:00","mode":"snapshot","storage":"local","comment":"x"}]))[0].clone();
        let mut e = JobEdit::from(&job);
        e.selection = Selection::All;
        e.comment = String::new();
        let f = update_params(&job, &e);
        assert!(f.contains(&("all".into(), "1".into())));
        assert!(f.contains(&("delete".into(), "comment,exclude".into())));
    }
}
