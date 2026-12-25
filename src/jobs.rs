//! Commands run for the MCP server as jobs that outlive a call.
//!
//! A placement runs for minutes, and how long a client waits for one tool
//! call differs from client to client and is not the server's to set. So a
//! command is started as a job: the call that starts it waits a short while
//! and returns the report if it is done by then, else the job's id, and
//! `job_status` picks it up from there.
//!
//! A job is a child process in a group of its own, its output in a log
//! file, and a small record on disk (`dir()`), so it does not die with the
//! server and a server started later (the client reconnected) still finds
//! it by its id. One job at a time on a board: a call for a board that has
//! one running is given that job, not a second run over the first (what a
//! client that timed out and tried again would otherwise start).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Job {
    pub id: String,
    /// What the job is: place, check (a placement checked: `plumb place --check`), route, fab, probe.
    pub command: String,
    /// The board the command reads or writes.
    pub board: PathBuf,
    /// Where the command writes its report, and where its output goes.
    pub report: PathBuf,
    pub log: PathBuf,
    pub pid: u32,
    /// When it started, in seconds since 1970.
    pub started: u64,
    /// Its exit status, once the server that started it has seen it end.
    pub exit: Option<i32>,
    pub cancelled: bool,
    /// Whether the result is to carry the pictures the report names.
    pub pictures: bool,
}

/// How a job stands.
#[derive(Debug, PartialEq)]
pub enum State {
    Running,
    /// Ended, with its exit status where it is known (a job whose server went
    /// away before it ended has none: its report says how it went).
    Ended(Option<i32>),
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Where the jobs' records are kept: `PLUMB_JOBS`, else the user's cache folder.
pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("PLUMB_JOBS") {
        return PathBuf::from(d);
    }
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    cache.join("plumb").join("jobs")
}

fn record(id: &str) -> PathBuf {
    // (an id is ours: letters, digits and dashes; anything else names no job)
    let safe: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    dir().join(format!("{safe}.json"))
}

pub fn load(id: &str) -> Option<Job> {
    serde_json::from_str(&std::fs::read_to_string(record(id)).ok()?).ok()
}

fn save(job: &Job) -> Result<(), String> {
    let path = record(&job.id);
    std::fs::create_dir_all(dir()).map_err(|e| format!("cannot make {}: {e}", dir().display()))?;
    // (written whole and moved into place: a reader never sees half a record)
    let part = path.with_extension("part");
    std::fs::write(&part, serde_json::to_string(job).unwrap()).and_then(|_| std::fs::rename(&part, &path)).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Is a process of this id running?
pub fn alive(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        // (a process that has ended and not been collected still has its folder: it says Z)
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat.rsplit(')').next().map(|rest| !rest.trim_start().starts_with('Z')).unwrap_or(true),
            Err(_) => false,
        }
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        std::process::Command::new("kill").args(["-0", &pid.to_string()]).stderr(std::process::Stdio::null()).status().map(|s| s.success()).unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()))
            .unwrap_or(false)
    }
}

pub fn state(job: &Job) -> State {
    match job.exit {
        Some(code) => State::Ended(Some(code)),
        None if alive(job.pid) => State::Running,
        None => State::Ended(None),
    }
}

/// The same file, however it was named.
fn same(a: &Path, b: &Path) -> bool {
    let whole = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()));
    whole(a) == whole(b)
}

/// The job running on this board now, if there is one.
pub fn running_on(board: &Path) -> Option<Job> {
    let entries = std::fs::read_dir(dir()).ok()?;
    entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().map(|x| x == "json").unwrap_or(false))
        .filter_map(|e| serde_json::from_str::<Job>(&std::fs::read_to_string(e.path()).ok()?).ok())
        .find(|j| same(&j.board, board) && state(j) == State::Running)
}

/// The last lines the job has said, each cut to a line's length; a cut one ends in " ..." (a
/// note cut at "overhang = 5.2" read as a value, 2026-12-06: the whole of it is in the report).
pub fn progress(job: &Job, lines: usize) -> Vec<String> {
    said(job, lines).into_iter().map(|l| if l.chars().count() > 200 { format!("{} ...", l.chars().take(200).collect::<String>()) } else { l }).collect()
}

/// The last lines the job said, whole: for a job that ended with no report, whose last line is
/// then the whole answer (an error cut at 200 letters named half a footprint, and the folder it
/// was looked for in was past the cut; 2026-12-08).
pub fn said(job: &Job, lines: usize) -> Vec<String> {
    let text = std::fs::read(&job.log).map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default();
    let all: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    all[all.len().saturating_sub(lines)..].iter().map(|l| l.to_string()).collect()
}

/// Seconds since the job started.
pub fn elapsed(job: &Job) -> u64 {
    now().saturating_sub(job.started)
}

/// The job's report, if the job wrote one (a report left by an earlier run is not it).
pub fn report(job: &Job) -> Option<serde_json::Value> {
    let written = std::fs::metadata(&job.report).ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
    if written + 1 < job.started {
        return None;
    }
    serde_json::from_str(&std::fs::read_to_string(&job.report).ok()?).ok()
}

/// Start `plumb <command> <input> --report <report> <options>` as a job on `board`.
/// Call inside the server's runtime: a task waits for the process and records how it ended.
/// `called`: what the job is called in its id and its status (a check is `plumb place --check`,
/// and was listed as a "place": a check made while a placement ran was handed the placement).
pub fn start(command: &str, called: &str, input: &Path, board: &Path, report: &Path, options: &[String], pictures: bool) -> Result<Job, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find the plumb binary: {e}"))?;
    let stem = board.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let name: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).take(24).collect();
    let started = now();
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0) % 0x1000000;
    let id = format!("{called}-{name}-{stamp:06x}");
    std::fs::create_dir_all(dir()).map_err(|e| format!("cannot make {}: {e}", dir().display()))?;
    let log = dir().join(format!("{id}.log"));
    let out = std::fs::File::create(&log).map_err(|e| format!("cannot write {}: {e}", log.display()))?;
    let mut cmd = tokio::process::Command::new(exe);
    cmd.arg(command).arg(input).arg("--report").arg(report).args(options);
    // (both streams into the log: a command that stops on bad input says why on the first)
    let both = out.try_clone().map_err(|e| format!("cannot write {}: {e}", log.display()))?;
    cmd.stdin(std::process::Stdio::null()).stdout(both).stderr(out);
    // a group of its own: what stops the server (the client going away) does not stop the job
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn().map_err(|e| format!("cannot run plumb: {e}"))?;
    let job = Job { id, command: called.to_string(), board: board.to_path_buf(), report: report.to_path_buf(), log, pid: child.id().unwrap_or(0), started, exit: None, cancelled: false, pictures };
    save(&job)?;
    let id = job.id.clone();
    tokio::spawn(async move {
        let code = child.wait().await.ok().and_then(|s| s.code()).unwrap_or(-1);
        // (the record as it now is: a cancel may have marked it meanwhile)
        if let Some(mut j) = load(&id) {
            j.exit = Some(code);
            let _ = save(&j);
        }
    });
    Ok(job)
}

/// The job once it has ended, or as it stands after `seconds`.
pub async fn wait(id: &str, seconds: u64) -> Option<Job> {
    let until = tokio::time::Instant::now() + Duration::from_secs(seconds);
    loop {
        let job = load(id)?;
        match state(&job) {
            State::Ended(Some(_)) => return Some(job),
            State::Ended(None) => {
                // (ended this moment: the task that records its status may be a step behind)
                tokio::time::sleep(Duration::from_millis(300)).await;
                return load(id);
            }
            State::Running if tokio::time::Instant::now() >= until => return Some(job),
            State::Running => tokio::time::sleep(Duration::from_millis(250)).await,
        }
    }
}

/// Stop a running job: the process and what it started.
pub fn cancel(job: &Job) -> Result<(), String> {
    let mut marked = job.clone();
    marked.cancelled = true;
    save(&marked)?;
    #[cfg(unix)]
    let stopped = std::process::Command::new("kill").args(["-TERM", "--", &format!("-{}", job.pid)]).status();
    #[cfg(not(unix))]
    let stopped = std::process::Command::new("taskkill").args(["/PID", &job.pid.to_string(), "/T", "/F"]).stdout(std::process::Stdio::null()).status();
    match stopped {
        Ok(s) if s.success() => Ok(()),
        Ok(_) => Err("the job could not be stopped (it may have ended)".into()),
        Err(e) => Err(format!("the job could not be stopped: {e}")),
    }
}

/// Records and logs of jobs that ended more than `days` ago are removed.
pub fn tidy(days: u64) {
    let Ok(entries) = std::fs::read_dir(dir()) else { return };
    for e in entries.filter_map(|e| e.ok()) {
        let path = e.path();
        if path.extension().map(|x| x != "json").unwrap_or(true) {
            continue;
        }
        let Some(job) = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Job>(&t).ok()) else { continue };
        if now().saturating_sub(job.started) > days * 86400 && state(&job) != State::Running {
            let _ = std::fs::remove_file(&job.log);
            let _ = std::fs::remove_file(&path);
        }
    }
}
