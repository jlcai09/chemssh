use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use crate::error::{AppError, AppResult};
use crate::security::validate_job_id;

static DIGITS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+$").expect("valid regex"));
static SBATCH_JOB_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Submitted batch job\s+(\S+)").expect("valid regex"));
static PBS_JOB_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(\d+(?:\.[A-Za-z0-9_.-]+)?)\b").expect("valid regex"));
static PBS_WORKDIR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|,)PBS_O_WORKDIR=([^,]+)").expect("valid regex"));

#[derive(Debug, Clone, Serialize)]
pub struct QueueJob {
    pub job_id: String,
    pub name: String,
    pub user: String,
    pub state: String,
    pub partition: String,
    pub nodes: Option<i64>,
    pub cpus: Option<i64>,
    pub time_used: String,
    pub time_limit: String,
    pub reason: String,
    pub workdir: Option<String>,
}

#[derive(Debug, Clone)]
pub struct QueueListResult {
    pub scheduler: &'static str,
    pub available: bool,
    pub message: String,
    pub items: Vec<QueueJob>,
}

#[derive(Debug, Clone)]
pub struct QueueActionResult {
    pub scheduler: &'static str,
    pub command: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct SubmitJobResult {
    pub scheduler: String,
    pub job_id: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SchedulerInfo {
    pub scheduler_type: &'static str,
    pub available: bool,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulerKind {
    Slurm,
    Pbs,
    Unavailable,
}

impl SchedulerKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Slurm => "slurm",
            Self::Pbs => "pbs",
            Self::Unavailable => "none",
        }
    }
}

struct CmdOutput {
    success: bool,
    stdout: String,
    stderr: String,
}

enum CmdError {
    Spawn(std::io::Error),
    Timeout,
}

fn run_command_with_timeout(cmd: &mut Command, timeout: Duration) -> Result<CmdOutput, CmdError> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(CmdError::Spawn)?;

    let stdout_handle = child.stdout.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = stdout_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    return Err(CmdError::Timeout);
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(CmdError::Spawn(e));
            }
        }
    };

    let stdout_bytes = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr_bytes = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    Ok(CmdOutput {
        success: status.success(),
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
    })
}

fn current_user() -> Option<String> {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .ok()
        .filter(|u| !u.is_empty())
        .or_else(|| {
            #[cfg(windows)]
            {
                std::env::var("USERNAME").ok().filter(|u| !u.is_empty())
            }
            #[cfg(not(windows))]
            {
                None
            }
        })
}

pub fn command_exists(name: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    #[cfg(windows)]
    let exts: Vec<String> = {
        let has_ext = Path::new(name).extension().is_some();
        if has_ext {
            vec![String::new()]
        } else {
            let pathext = std::env::var("PATHEXT")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".to_string());
            let mut list: Vec<String> = pathext
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .collect();
            list.insert(0, String::new());
            list
        }
    };
    for dir in std::env::split_paths(&path_var) {
        #[cfg(windows)]
        {
            for ext in &exts {
                let candidate = dir.join(format!("{name}{ext}"));
                if candidate.is_file() {
                    return true;
                }
            }
        }
        #[cfg(not(windows))]
        {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return true;
            }
        }
    }
    false
}

pub fn detect_scheduler(configured: &str) -> SchedulerKind {
    match configured.trim().to_ascii_lowercase().as_str() {
        "slurm" => {
            if command_exists("squeue") {
                SchedulerKind::Slurm
            } else {
                SchedulerKind::Unavailable
            }
        }
        "pbs" => {
            if command_exists("qstat") {
                SchedulerKind::Pbs
            } else {
                SchedulerKind::Unavailable
            }
        }
        _ => {
            if command_exists("squeue") {
                SchedulerKind::Slurm
            } else if command_exists("qstat") {
                SchedulerKind::Pbs
            } else {
                SchedulerKind::Unavailable
            }
        }
    }
}

pub fn scheduler_info(configured: &str) -> SchedulerInfo {
    let kind = detect_scheduler(configured);
    match kind {
        SchedulerKind::Slurm => SchedulerInfo {
            scheduler_type: "slurm",
            available: true,
            message: "Slurm scheduler detected".to_string(),
        },
        SchedulerKind::Pbs => SchedulerInfo {
            scheduler_type: "pbs",
            available: true,
            message: "PBS scheduler detected".to_string(),
        },
        SchedulerKind::Unavailable => SchedulerInfo {
            scheduler_type: "none",
            available: false,
            message: "No supported scheduler CLI (squeue/qstat) found on PATH".to_string(),
        },
    }
}

pub fn list_queue(configured: &str, all_users: bool) -> AppResult<QueueListResult> {
    let kind = detect_scheduler(configured);
    match kind {
        SchedulerKind::Slurm => list_slurm_jobs(all_users),
        SchedulerKind::Pbs => list_pbs_jobs(all_users),
        SchedulerKind::Unavailable => {
            let (scheduler, cli_name) = match configured.trim().to_ascii_lowercase().as_str() {
                "pbs" => ("pbs", "qstat"),
                "slurm" => ("slurm", "squeue"),
                _ => ("none", "squeue/qstat"),
            };
            Ok(QueueListResult {
                scheduler,
                available: false,
                message: format!("{cli_name} command was not found on this host"),
                items: Vec::new(),
            })
        }
    }
}

fn list_slurm_jobs(all_users: bool) -> AppResult<QueueListResult> {
    if let Some(items) = list_slurm_jobs_json(all_users) {
        return Ok(QueueListResult {
            scheduler: "slurm",
            available: true,
            message: String::new(),
            items,
        });
    }
    list_slurm_jobs_text(all_users)
}

fn list_slurm_jobs_json(all_users: bool) -> Option<Vec<QueueJob>> {
    let mut cmd = Command::new("squeue");
    if !all_users
        && let Some(user) = current_user()
    {
        cmd.args(["-u", &user]);
    }
    cmd.arg("--json");
    let output = run_command_with_timeout(&mut cmd, Duration::from_secs(8)).ok()?;
    if !output.success || output.stdout.trim().is_empty() {
        return None;
    }
    let payload: Value = serde_json::from_str(&output.stdout).ok()?;
    let jobs = payload.get("jobs")?.as_array()?;
    let items: Vec<QueueJob> = jobs
        .iter()
        .filter_map(|v| v.as_object())
        .map(queue_item_from_slurm_json)
        .collect();
    // Match Python: fall back to formatted text output when JSON omits workdir or elapsed time.
    if !items.is_empty()
        && (items.iter().all(|i| i.workdir.as_deref().unwrap_or("").is_empty())
            || items.iter().all(|i| i.time_used.is_empty()))
    {
        return None;
    }
    Some(items)
}

fn unwrap_slurm_json_value(value: Option<&Value>) -> Option<&Value> {
    let v = value?;
    if let Some(obj) = v.as_object() {
        for key in ["number", "value", "raw", "seconds"] {
            if let Some(inner) = obj.get(key) {
                return Some(inner);
            }
        }
    }
    Some(v)
}

fn value_as_non_empty_str(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Array(arr) => {
            let parts: Vec<String> = arr
                .iter()
                .filter_map(|item| match item {
                    Value::String(s) if !s.is_empty() => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    _ => None,
                })
                .collect();
            if parts.is_empty() {
                None
            } else {
                Some(parts.join(","))
            }
        }
        _ => None,
    }
}

fn value_as_i64(v: Option<&Value>) -> Option<i64> {
    let v = unwrap_slurm_json_value(v)?;
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn first_present_str(values: &[Option<&Value>]) -> String {
    for val in values {
        if let Some(s) = value_as_non_empty_str(*val) {
            return s;
        }
    }
    String::new()
}

fn seconds_to_d_hhmmss(seconds: i64) -> String {
    let secs_total = seconds.max(0);
    let days = secs_total / 86_400;
    let rem = secs_total % 86_400;
    let hours = rem / 3_600;
    let rem = rem % 3_600;
    let minutes = rem / 60;
    let secs = rem % 60;
    if days > 0 {
        format!("{days}-{hours:02}:{minutes:02}:{secs:02}")
    } else {
        format!("{hours:02}:{minutes:02}:{secs:02}")
    }
}

fn format_slurm_elapsed(value: Option<&Value>) -> String {
    let Some(v) = unwrap_slurm_json_value(value) else {
        return String::new();
    };
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                seconds_to_d_hhmmss(i)
            } else if let Some(f) = n.as_f64() {
                seconds_to_d_hhmmss(f as i64)
            } else {
                String::new()
            }
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty()
                || matches!(
                    trimmed,
                    "UNLIMITED" | "INFINITE" | "NOT_SET" | "N/A" | "INVALID"
                )
            {
                return trimmed.to_string();
            }
            if DIGITS_RE.is_match(trimmed)
                && let Ok(secs) = trimmed.parse::<i64>()
            {
                return seconds_to_d_hhmmss(secs);
            }
            trimmed.to_string()
        }
        _ => String::new(),
    }
}

fn format_slurm_json_limit(value: Option<&Value>) -> String {
    let Some(raw) = value else {
        return String::new();
    };
    if let Some(obj) = raw.as_object() {
        if obj.get("infinite") == Some(&Value::Bool(true)) {
            return "UNLIMITED".to_string();
        }
        if obj.get("set") == Some(&Value::Bool(false)) {
            return "NOT_SET".to_string();
        }
        if let Some(secs) = obj.get("seconds") {
            return format_slurm_elapsed(Some(secs));
        }
    }
    let Some(unwrapped) = unwrap_slurm_json_value(Some(raw)) else {
        return String::new();
    };
    let text = match unwrapped {
        Value::Null => return String::new(),
        Value::Bool(b) => return b.to_string(),
        Value::Number(n) => n
            .as_i64()
            .map(|i| i.to_string())
            .or_else(|| n.as_f64().map(|f| (f as i64).to_string()))
            .unwrap_or_default(),
        Value::String(s) => s.trim().to_string(),
        _ => return String::new(),
    };
    if DIGITS_RE.is_match(&text)
        && let Ok(minutes) = text.parse::<u64>()
    {
        if minutes == 0xFFFF_FFFF {
            return "UNLIMITED".to_string();
        }
        if minutes == 0xFFFF_FFFE {
            return "NOT_SET".to_string();
        }
        return seconds_to_d_hhmmss((minutes as i64).saturating_mul(60));
    }
    text
}

fn queue_item_from_slurm_json(job: &serde_json::Map<String, Value>) -> QueueJob {
    let resources = job.get("resources").and_then(|v| v.as_object());
    let time_obj = job.get("time").and_then(|v| v.as_object());
    let state = first_present_str(&[job.get("job_state"), job.get("state"), job.get("JobState")]);
    let partition = first_present_str(&[
        job.get("partition"),
        job.get("partition_name"),
        job.get("Partition"),
    ]);
    let reason = first_present_str(&[
        job.get("state_reason"),
        job.get("reason"),
        job.get("Reason"),
        job.get("nodes"),
    ]);
    let nodes = value_as_i64(job.get("nodes"))
        .or_else(|| value_as_i64(resources.and_then(|r| r.get("nodes"))))
        .or_else(|| value_as_i64(job.get("NumNodes")));
    let cpus = value_as_i64(job.get("cpus"))
        .or_else(|| value_as_i64(resources.and_then(|r| r.get("cpus"))))
        .or_else(|| value_as_i64(job.get("NumCPUs")));
    let time_used = [
        job.get("time_used"),
        job.get("elapsed_time"),
        job.get("run_time"),
        job.get("runtime"),
        job.get("RunTime"),
        job.get("elapsed"),
        job.get("Elapsed"),
        job.get("ElapsedRaw"),
        time_obj.and_then(|t| t.get("elapsed")),
        time_obj.and_then(|t| t.get("elapsed_time")),
        time_obj.and_then(|t| t.get("used")),
    ]
    .into_iter()
    .map(format_slurm_elapsed)
    .find(|s| !s.is_empty())
    .unwrap_or_default();
    let time_limit = [
        format_slurm_json_limit(job.get("time_limit")),
        value_as_non_empty_str(job.get("TimeLimit")).unwrap_or_default(),
        format_slurm_json_limit(time_obj.and_then(|t| t.get("limit"))),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_default();
    let workdir = [
        job.get("working_directory"),
        job.get("work_dir"),
        job.get("workdir"),
        job.get("current_working_directory"),
        job.get("WorkDir"),
    ]
    .into_iter()
    .find_map(value_as_non_empty_str);

    QueueJob {
        job_id: first_present_str(&[job.get("job_id"), job.get("id"), job.get("JobId")]),
        name: first_present_str(&[job.get("name"), job.get("job_name"), job.get("JobName")]),
        user: first_present_str(&[job.get("user_name"), job.get("user"), job.get("UserId")]),
        state,
        partition,
        nodes,
        cpus,
        time_used,
        time_limit,
        reason,
        workdir,
    }
}

fn list_slurm_jobs_text(all_users: bool) -> AppResult<QueueListResult> {
    let mut cmd = Command::new("squeue");
    if !all_users
        && let Some(user) = current_user()
    {
        cmd.args(["-u", &user]);
    }
    cmd.args(["-h", "-o", "%i|%j|%u|%T|%M|%l|%D|%C|%R|%P|%Z"]);
    let output = match run_command_with_timeout(&mut cmd, Duration::from_secs(8)) {
        Ok(out) => out,
        Err(CmdError::Timeout) => {
            return Err(AppError::new(
                "SQUEUE_TIMEOUT",
                "squeue timed out",
                StatusCode::GATEWAY_TIMEOUT,
            ));
        }
        Err(CmdError::Spawn(e)) => {
            return Err(AppError::internal("SCHEDULER_ERROR", e.to_string()));
        }
    };
    if !output.success {
        let msg = output.stderr.trim();
        return Ok(QueueListResult {
            scheduler: "slurm",
            available: false,
            message: if msg.is_empty() {
                "squeue failed".to_string()
            } else {
                msg.to_string()
            },
            items: Vec::new(),
        });
    }
    let mut jobs = Vec::new();
    for line in output.stdout.lines() {
        let parts: Vec<&str> = line.split('|').collect();
        if parts.len() < 10 {
            continue;
        }
        let workdir = parts
            .get(10)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        jobs.push(QueueJob {
            job_id: parts[0].trim().to_string(),
            name: parts[1].trim().to_string(),
            user: parts[2].trim().to_string(),
            state: parts[3].trim().to_string(),
            partition: parts[9].trim().to_string(),
            nodes: parts[6].trim().parse::<i64>().ok(),
            cpus: parts[7].trim().parse::<i64>().ok(),
            time_used: parts[4].trim().to_string(),
            time_limit: parts[5].trim().to_string(),
            reason: parts[8].trim().to_string(),
            workdir,
        });
    }
    Ok(QueueListResult {
        scheduler: "slurm",
        available: true,
        message: String::new(),
        items: jobs,
    })
}

fn pbs_state_label(state: &str) -> String {
    match state.trim().to_ascii_uppercase().as_str() {
        "B" => "ARRAY".to_string(),
        "C" => "COMPLETED".to_string(),
        "E" => "EXITING".to_string(),
        "F" => "FINISHED".to_string(),
        "H" => "HELD".to_string(),
        "M" => "MOVED".to_string(),
        "Q" => "PENDING".to_string(),
        "R" => "RUNNING".to_string(),
        "S" | "U" => "SUSPENDED".to_string(),
        "T" => "TRANSITING".to_string(),
        "W" => "WAITING".to_string(),
        other => other.to_string(),
    }
}

fn parse_select_ncpus(select_value: &str) -> Option<i64> {
    if select_value.is_empty() {
        return None;
    }
    let mut total: i64 = 0;
    let mut found = false;
    for chunk in select_value.split('+') {
        let mut multiplier: i64 = 1;
        let mut parts: Vec<&str> = chunk.split(':').collect();
        if let Some(first) = parts.first()
            && !first.is_empty()
            && first.bytes().all(|b| b.is_ascii_digit())
            && let Ok(m) = first.parse::<i64>()
        {
            multiplier = m;
            parts.remove(0);
        }
        for part in parts {
            if let Some(val) = part.strip_prefix("ncpus=")
                && let Ok(n) = val.parse::<i64>()
            {
                total = total.saturating_add(multiplier.saturating_mul(n));
                found = true;
            }
        }
    }
    if found { Some(total) } else { None }
}

fn extract_pbs_workdir(kv: &HashMap<String, String>) -> Option<String> {
    for key in ["init_work_dir", "workdir", "PBS_O_WORKDIR"] {
        if let Some(val) = kv.get(key).filter(|s| !s.is_empty()) {
            return Some(val.clone());
        }
    }
    if let Some(vars) = kv.get("Variable_List")
        && let Some(caps) = PBS_WORKDIR_RE.captures(vars)
        && let Some(m) = caps.get(1)
    {
        return Some(m.as_str().to_string());
    }
    None
}

fn list_pbs_jobs(all_users: bool) -> AppResult<QueueListResult> {
    let full_cmds: Vec<Vec<String>> = if all_users {
        vec![vec!["-f".to_string()]]
    } else if let Some(user) = current_user() {
        vec![
            vec!["-f".to_string(), "-u".to_string(), user.clone()],
            vec!["-u".to_string(), user, "-f".to_string()],
        ]
    } else {
        vec![vec!["-f".to_string()]]
    };

    let mut last_err = String::new();
    for args in full_cmds {
        let mut cmd = Command::new("qstat");
        cmd.args(&args);
        match run_command_with_timeout(&mut cmd, Duration::from_secs(8)) {
            Ok(out) if out.success => {
                let jobs = parse_pbs_full(&out.stdout);
                if !jobs.is_empty() || out.stdout.trim().is_empty() {
                    return Ok(QueueListResult {
                        scheduler: "pbs",
                        available: true,
                        message: String::new(),
                        items: jobs,
                    });
                }
            }
            Ok(out) => {
                last_err = out.stderr.trim().to_string();
            }
            Err(CmdError::Timeout) => {
                return Err(AppError::new(
                    "QSTAT_TIMEOUT",
                    "qstat timed out",
                    StatusCode::GATEWAY_TIMEOUT,
                ));
            }
            Err(CmdError::Spawn(e)) => {
                return Err(AppError::internal("SCHEDULER_ERROR", e.to_string()));
            }
        }
    }

    // Fallback: summary `qstat` table.
    let mut cmd = Command::new("qstat");
    if !all_users
        && let Some(user) = current_user()
    {
        cmd.args(["-u", &user]);
    }
    match run_command_with_timeout(&mut cmd, Duration::from_secs(8)) {
        Ok(out) if out.success => {
            let jobs: Vec<QueueJob> = out
                .stdout
                .lines()
                .filter_map(parse_pbs_summary_line)
                .collect();
            Ok(QueueListResult {
                scheduler: "pbs",
                available: true,
                message: String::new(),
                items: jobs,
            })
        }
        Ok(out) => {
            let msg = if !out.stderr.trim().is_empty() {
                out.stderr.trim().to_string()
            } else if !last_err.is_empty() {
                last_err
            } else {
                "qstat failed".to_string()
            };
            Ok(QueueListResult {
                scheduler: "pbs",
                available: false,
                message: msg,
                items: Vec::new(),
            })
        }
        Err(CmdError::Timeout) => Err(AppError::new(
            "QSTAT_TIMEOUT",
            "qstat timed out",
            StatusCode::GATEWAY_TIMEOUT,
        )),
        Err(CmdError::Spawn(e)) => Err(AppError::internal("SCHEDULER_ERROR", e.to_string())),
    }
}

fn parse_pbs_summary_line(line: &str) -> Option<QueueJob> {
    let trimmed = line.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.to_ascii_lowercase().starts_with("job id")
    {
        return None;
    }
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    if parts.len() < 6 {
        return None;
    }
    Some(QueueJob {
        job_id: parts[0].to_string(),
        name: parts[1].to_string(),
        user: parts[2].to_string(),
        state: pbs_state_label(parts[4]),
        partition: parts[5].to_string(),
        nodes: None,
        cpus: None,
        time_used: parts[3].to_string(),
        time_limit: String::new(),
        reason: String::new(),
        workdir: None,
    })
}

fn parse_pbs_records(stdout: &str) -> Vec<(String, HashMap<String, String>)> {
    let mut records = Vec::new();
    let mut current_id: Option<String> = None;
    let mut kv: HashMap<String, String> = HashMap::new();
    let mut last_key: Option<String> = None;

    for raw_line in stdout.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("Job Id:") {
            if let Some(id) = current_id.take() {
                records.push((id, std::mem::take(&mut kv)));
            }
            current_id = Some(rest.trim().to_string());
            last_key = None;
            continue;
        }
        if current_id.is_none() {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim().to_string();
            kv.insert(key.clone(), v.trim().to_string());
            last_key = Some(key);
        } else if let Some(k) = &last_key
            && let Some(v) = kv.get_mut(k)
        {
            v.push_str(trimmed);
        }
    }
    if let Some(id) = current_id.take() {
        records.push((id, kv));
    }
    records
}

pub fn parse_pbs_full(stdout: &str) -> Vec<QueueJob> {
    parse_pbs_records(stdout)
        .into_iter()
        .map(|(job_id, kv)| {
            let nodes = kv
                .get("Resource_List.nodect")
                .or_else(|| kv.get("Resource_List.nodes"))
                .and_then(|s| s.trim().parse::<i64>().ok());
            let cpus = kv
                .get("Resource_List.ncpus")
                .and_then(|s| s.trim().parse::<i64>().ok())
                .or_else(|| kv.get("Resource_List.select").and_then(|s| parse_select_ncpus(s)));
            let reason = kv
                .get("comment")
                .filter(|s| !s.is_empty())
                .or_else(|| kv.get("Hold_Types").filter(|s| !s.is_empty()))
                .cloned()
                .unwrap_or_default();
            QueueJob {
                job_id,
                name: kv.get("Job_Name").cloned().unwrap_or_default(),
                user: kv
                    .get("Job_Owner")
                    .map(|s| s.split('@').next().unwrap_or(s).to_string())
                    .unwrap_or_default(),
                state: pbs_state_label(kv.get("job_state").map(String::as_str).unwrap_or("")),
                partition: kv.get("queue").cloned().unwrap_or_default(),
                nodes,
                cpus,
                time_used: kv
                    .get("resources_used.walltime")
                    .cloned()
                    .unwrap_or_default(),
                time_limit: kv
                    .get("Resource_List.walltime")
                    .cloned()
                    .unwrap_or_default(),
                reason,
                workdir: extract_pbs_workdir(&kv),
            }
        })
        .collect()
}

pub fn job_detail(configured: &str, job_id: &str) -> AppResult<HashMap<String, String>> {
    validate_job_id(job_id)?;
    let kind = detect_scheduler(configured);
    match kind {
        SchedulerKind::Slurm => {
            if !command_exists("scontrol") {
                return Err(AppError::new(
                    "SCONTROL_NOT_FOUND",
                    "scontrol command was not found on this host",
                    StatusCode::SERVICE_UNAVAILABLE,
                ));
            }
            let mut cmd = Command::new("scontrol");
            cmd.args(["show", "job", job_id]);
            let out = run_command_with_timeout(&mut cmd, Duration::from_secs(8)).map_err(|e| {
                match e {
                    CmdError::Timeout => AppError::new(
                        "SCONTROL_TIMEOUT",
                        "scontrol timed out",
                        StatusCode::GATEWAY_TIMEOUT,
                    ),
                    CmdError::Spawn(err) => AppError::internal("SCHEDULER_ERROR", err.to_string()),
                }
            })?;
            if !out.success {
                let msg = out.stderr.trim();
                return Err(AppError::new(
                    "JOB_DETAIL_FAILED",
                    if msg.is_empty() {
                        "scontrol failed".to_string()
                    } else {
                        msg.to_string()
                    },
                    StatusCode::BAD_GATEWAY,
                ));
            }
            let mut map = HashMap::new();
            for token in out.stdout.split_whitespace() {
                if let Some((k, v)) = token.split_once('=') {
                    map.insert(k.to_string(), v.to_string());
                }
            }
            let time_used = ["time_used", "RunTime", "run_time", "Elapsed", "ElapsedRaw"]
                .into_iter()
                .find_map(|k| map.get(k))
                .map(|s| format_slurm_elapsed(Some(&Value::String(s.clone()))))
                .unwrap_or_default();
            if !time_used.is_empty() {
                map.entry("time_used".to_string()).or_insert(time_used);
            }
            let time_limit = ["time_limit", "TimeLimit", "time_limit_str"]
                .into_iter()
                .find_map(|k| map.get(k).cloned())
                .unwrap_or_default();
            if !time_limit.is_empty() {
                map.entry("time_limit".to_string()).or_insert(time_limit);
            }
            Ok(map)
        }
        SchedulerKind::Pbs => {
            if !command_exists("qstat") {
                return Err(AppError::new(
                    "QSTAT_NOT_FOUND",
                    "qstat command was not found on this host",
                    StatusCode::SERVICE_UNAVAILABLE,
                ));
            }
            let mut cmd = Command::new("qstat");
            cmd.args(["-f", job_id]);
            let out = run_command_with_timeout(&mut cmd, Duration::from_secs(8)).map_err(|e| {
                match e {
                    CmdError::Timeout => AppError::new(
                        "QSTAT_TIMEOUT",
                        "qstat timed out",
                        StatusCode::GATEWAY_TIMEOUT,
                    ),
                    CmdError::Spawn(err) => AppError::internal("SCHEDULER_ERROR", err.to_string()),
                }
            })?;
            if !out.success {
                let msg = out.stderr.trim();
                return Err(AppError::new(
                    "JOB_DETAIL_FAILED",
                    if msg.is_empty() {
                        "qstat failed".to_string()
                    } else {
                        msg.to_string()
                    },
                    StatusCode::BAD_GATEWAY,
                ));
            }
            let records = parse_pbs_records(&out.stdout);
            Ok(records
                .into_iter()
                .next()
                .map(|(_, kv)| kv)
                .unwrap_or_default())
        }
        SchedulerKind::Unavailable => Err(AppError::new(
            "SCHEDULER_UNAVAILABLE",
            "No supported scheduler found",
            StatusCode::SERVICE_UNAVAILABLE,
        )),
    }
}

pub fn job_action(configured: &str, job_id: &str, action: &str) -> AppResult<QueueActionResult> {
    validate_job_id(job_id)?;
    let kind = detect_scheduler(configured);
    let act = action.trim().to_ascii_lowercase();
    let (program, args, display_cmd, err_code, default_msg): (
        &str,
        Vec<&str>,
        String,
        String,
        String,
    ) = match (kind, act.as_str()) {
        (SchedulerKind::Slurm, "cancel") => (
            "scancel",
            vec![job_id],
            "scancel".to_string(),
            "SCANCEL_FAILED".to_string(),
            format!("Cancelled job {job_id}"),
        ),
        (SchedulerKind::Slurm, "hold") => (
            "scontrol",
            vec!["hold", job_id],
            "scontrol hold".to_string(),
            "SCONTROL_HOLD_FAILED".to_string(),
            format!("Hold requested for job {job_id}"),
        ),
        (SchedulerKind::Slurm, "release") => (
            "scontrol",
            vec!["release", job_id],
            "scontrol release".to_string(),
            "SCONTROL_RELEASE_FAILED".to_string(),
            format!("Release requested for job {job_id}"),
        ),
        (SchedulerKind::Pbs, "cancel") => (
            "qdel",
            vec![job_id],
            "qdel".to_string(),
            "QDEL_FAILED".to_string(),
            format!("Cancelled job {job_id}"),
        ),
        (SchedulerKind::Pbs, "hold") => (
            "qhold",
            vec![job_id],
            "qhold".to_string(),
            "QHOLD_FAILED".to_string(),
            format!("qhold requested for job {job_id}"),
        ),
        (SchedulerKind::Pbs, "release") => (
            "qrls",
            vec![job_id],
            "qrls".to_string(),
            "QRLS_FAILED".to_string(),
            format!("qrls requested for job {job_id}"),
        ),
        (SchedulerKind::Unavailable, _) => {
            return Err(AppError::new(
                "SCHEDULER_UNAVAILABLE",
                "No supported scheduler found",
                StatusCode::SERVICE_UNAVAILABLE,
            ));
        }
        _ => {
            return Err(AppError::bad_request(
                "INVALID_ACTION",
                format!("Unsupported job action: {action}"),
            ));
        }
    };
    if !command_exists(program) {
        return Err(AppError::new(
            format!("{}_NOT_FOUND", program.to_ascii_uppercase()),
            format!("{program} command was not found on this host"),
            StatusCode::SERVICE_UNAVAILABLE,
        ));
    }
    let mut cmd = Command::new(program);
    cmd.args(&args);
    let out = run_command_with_timeout(&mut cmd, Duration::from_secs(8)).map_err(|e| match e {
        CmdError::Timeout => AppError::new(
            format!("{}_TIMEOUT", program.to_ascii_uppercase()),
            format!("{program} timed out"),
            StatusCode::GATEWAY_TIMEOUT,
        ),
        CmdError::Spawn(err) => AppError::internal("SCHEDULER_ERROR", err.to_string()),
    })?;
    let message = if !out.stderr.trim().is_empty() {
        out.stderr.trim().to_string()
    } else if !out.stdout.trim().is_empty() {
        out.stdout.trim().to_string()
    } else {
        default_msg
    };
    if !out.success {
        return Err(AppError::new(err_code, message, StatusCode::BAD_GATEWAY));
    }
    Ok(QueueActionResult {
        scheduler: kind.as_str(),
        command: display_cmd,
        message,
    })
}

pub fn submit_job(
    configured: &str,
    script: &str,
    workdir: &Path,
    command_override: Option<&str>,
    extra_args: &[String],
) -> AppResult<SubmitJobResult> {
    let kind = detect_scheduler(configured);
    let program = match command_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("sbatch") => "sbatch",
        Some("qsub") => "qsub",
        Some(other) => {
            return Err(AppError::bad_request(
                "INVALID_SUBMIT_COMMAND",
                format!("Unsupported submit command: {other}"),
            ));
        }
        None => match kind {
            SchedulerKind::Slurm => "sbatch",
            SchedulerKind::Pbs => "qsub",
            SchedulerKind::Unavailable => {
                return Err(AppError::new(
                    "SCHEDULER_UNAVAILABLE",
                    "No supported scheduler found",
                    StatusCode::SERVICE_UNAVAILABLE,
                ));
            }
        },
    };
    if !command_exists(program) {
        return Err(AppError::new(
            format!("{}_NOT_FOUND", program.to_ascii_uppercase()),
            format!("{program} command was not found on this host"),
            StatusCode::SERVICE_UNAVAILABLE,
        ));
    }
    let mut cmd = Command::new(program);
    cmd.current_dir(workdir);
    for arg in extra_args {
        if arg.contains('\0') {
            return Err(AppError::bad_request(
                "INVALID_ARG",
                "Argument contains null byte",
            ));
        }
        cmd.arg(arg);
    }
    cmd.arg(script);
    let out =
        run_command_with_timeout(&mut cmd, Duration::from_secs(20)).map_err(|e| match e {
            CmdError::Timeout => AppError::new(
                format!("{}_TIMEOUT", program.to_ascii_uppercase()),
                format!("{program} timed out"),
                StatusCode::GATEWAY_TIMEOUT,
            ),
            CmdError::Spawn(err) => AppError::internal("SCHEDULER_ERROR", err.to_string()),
        })?;
    let message = if !out.stdout.trim().is_empty() {
        out.stdout.trim().to_string()
    } else {
        out.stderr.trim().to_string()
    };
    if !out.success {
        return Err(AppError::new(
            format!("{}_FAILED", program.to_ascii_uppercase()),
            if message.is_empty() {
                format!("{program} failed")
            } else {
                message
            },
            StatusCode::BAD_GATEWAY,
        ));
    }
    let job_id = if program == "sbatch" {
        SBATCH_JOB_ID_RE
            .captures(&message)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_string())
    } else {
        PBS_JOB_ID_RE
            .captures(&message)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_string())
    };
    Ok(SubmitJobResult {
        scheduler: program.to_string(),
        job_id,
        message,
    })
}
