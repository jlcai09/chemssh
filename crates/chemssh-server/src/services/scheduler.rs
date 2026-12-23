use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

use serde::Serialize;

use crate::error::{AppError, AppResult};
use crate::security::validate_job_id;

#[derive(Debug, Clone, Serialize)]
pub struct QueueJob {
    pub job_id: String,
    pub name: String,
    pub user: String,
    pub partition: String,
    pub state: String,
    pub time: String,
    pub nodes: String,
    pub nodelist: String,
    pub workdir: String,
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw: Option<HashMap<String, String>>,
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

pub fn list_queue(configured: &str, all_users: bool) -> AppResult<(SchedulerKind, Vec<QueueJob>)> {
    let kind = detect_scheduler(configured);
    match kind {
        SchedulerKind::Slurm => Ok((kind, list_slurm_jobs(all_users)?)),
        SchedulerKind::Pbs => Ok((kind, list_pbs_jobs(all_users)?)),
        SchedulerKind::Unavailable => Err(AppError::new(
            "SCHEDULER_UNAVAILABLE",
            "No supported scheduler (squeue/qstat) found",
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
        )),
    }
}

fn list_slurm_jobs(all_users: bool) -> AppResult<Vec<QueueJob>> {
    let mut cmd = Command::new("squeue");
    cmd.args(["-o", "%i|%j|%u|%P|%T|%M|%D|%R|%Z|%o", "--noheader"]);
    if !all_users
        && let Some(user) = current_user()
    {
        cmd.args(["-u", &user]);
    }
    let output = cmd
        .output()
        .map_err(|e| AppError::internal("SCHEDULER_ERROR", e.to_string()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(AppError::internal(
            "SCHEDULER_ERROR",
            format!("squeue failed: {}", stderr.trim()),
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut jobs = Vec::new();
    for line in stdout.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.splitn(10, '|').collect();
        if parts.len() < 8 {
            continue;
        }
        jobs.push(QueueJob {
            job_id: parts[0].trim().to_string(),
            name: parts[1].trim().to_string(),
            user: parts[2].trim().to_string(),
            partition: parts[3].trim().to_string(),
            state: parts[4].trim().to_string(),
            time: parts[5].trim().to_string(),
            nodes: parts[6].trim().to_string(),
            nodelist: parts[7].trim().to_string(),
            workdir: parts.get(8).copied().unwrap_or("").trim().to_string(),
            command: parts.get(9).copied().unwrap_or("").trim().to_string(),
            raw: None,
        });
    }
    Ok(jobs)
}

fn list_pbs_jobs(all_users: bool) -> AppResult<Vec<QueueJob>> {
    let mut cmd = Command::new("qstat");
    cmd.args(["-f"]);
    if !all_users
        && let Some(user) = current_user()
    {
        cmd.args(["-u", &user]);
    }
    let output = cmd
        .output()
        .map_err(|e| AppError::internal("SCHEDULER_ERROR", e.to_string()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(AppError::internal(
            "SCHEDULER_ERROR",
            format!("qstat failed: {}", stderr.trim()),
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(parse_pbs_full(&stdout))
}

pub fn parse_pbs_full(stdout: &str) -> Vec<QueueJob> {
    let mut jobs = Vec::new();
    let mut current_id: Option<String> = None;
    let mut kv: HashMap<String, String> = HashMap::new();
    let mut last_key: Option<String> = None;

    let flush = |jobs: &mut Vec<QueueJob>, id: Option<String>, kv: &mut HashMap<String, String>| {
        if let Some(job_id) = id {
            let workdir = kv
                .get("init_work_dir")
                .or_else(|| kv.get("Variable_List"))
                .cloned()
                .unwrap_or_default();
            let workdir = if workdir.contains("PBS_O_WORKDIR=") {
                workdir
                    .split(',')
                    .find_map(|p| p.strip_prefix("PBS_O_WORKDIR="))
                    .unwrap_or("")
                    .to_string()
            } else {
                workdir
            };
            jobs.push(QueueJob {
                job_id,
                name: kv.get("Job_Name").cloned().unwrap_or_default(),
                user: kv
                    .get("Job_Owner")
                    .map(|s| s.split('@').next().unwrap_or(s).to_string())
                    .unwrap_or_default(),
                partition: kv.get("queue").cloned().unwrap_or_default(),
                state: kv.get("job_state").cloned().unwrap_or_default(),
                time: kv
                    .get("resources_used.walltime")
                    .cloned()
                    .unwrap_or_default(),
                nodes: kv
                    .get("Resource_List.nodect")
                    .cloned()
                    .unwrap_or_default(),
                nodelist: kv.get("exec_host").cloned().unwrap_or_default(),
                workdir,
                command: kv.get("Submit_arguments").cloned().unwrap_or_default(),
                raw: None,
            });
        }
        kv.clear();
    };

    for raw_line in stdout.lines() {
        if let Some(rest) = raw_line.strip_prefix("Job Id: ") {
            flush(&mut jobs, current_id.take(), &mut kv);
            current_id = Some(rest.trim().to_string());
            last_key = None;
        } else if raw_line.starts_with('\t') {
            if let Some(k) = &last_key {
                if let Some(v) = kv.get_mut(k) {
                    v.push_str(raw_line.trim());
                }
            }
        } else if let Some((k, v)) = raw_line.trim().split_once(" = ") {
            let key = k.trim().to_string();
            kv.insert(key.clone(), v.trim().to_string());
            last_key = Some(key);
        }
    }
    flush(&mut jobs, current_id.take(), &mut kv);
    jobs
}

pub fn job_detail(configured: &str, job_id: &str) -> AppResult<HashMap<String, String>> {
    validate_job_id(job_id)?;
    let kind = detect_scheduler(configured);
    match kind {
        SchedulerKind::Slurm => {
            let out = Command::new("scontrol")
                .args(["show", "job", job_id])
                .output()
                .map_err(|e| AppError::internal("SCHEDULER_ERROR", e.to_string()))?;
            if !out.status.success() {
                return Err(AppError::not_found(
                    "JOB_NOT_FOUND",
                    String::from_utf8_lossy(&out.stderr).trim().to_string(),
                ));
            }
            let text = String::from_utf8_lossy(&out.stdout);
            let mut map = HashMap::new();
            for token in text.split_whitespace() {
                if let Some((k, v)) = token.split_once('=') {
                    map.insert(k.to_string(), v.to_string());
                }
            }
            Ok(map)
        }
        SchedulerKind::Pbs => {
            let out = Command::new("qstat")
                .args(["-f", job_id])
                .output()
                .map_err(|e| AppError::internal("SCHEDULER_ERROR", e.to_string()))?;
            if !out.status.success() {
                return Err(AppError::not_found(
                    "JOB_NOT_FOUND",
                    String::from_utf8_lossy(&out.stderr).trim().to_string(),
                ));
            }
            let text = String::from_utf8_lossy(&out.stdout);
            let mut map = HashMap::new();
            for line in text.lines() {
                if let Some((k, v)) = line.trim().split_once(" = ") {
                    map.insert(k.trim().to_string(), v.trim().to_string());
                }
            }
            Ok(map)
        }
        SchedulerKind::Unavailable => Err(AppError::new(
            "SCHEDULER_UNAVAILABLE",
            "No supported scheduler found",
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
        )),
    }
}

pub fn job_action(configured: &str, job_id: &str, action: &str) -> AppResult<String> {
    validate_job_id(job_id)?;
    let kind = detect_scheduler(configured);
    let (program, args): (&str, Vec<&str>) = match (kind, action) {
        (SchedulerKind::Slurm, "cancel") => ("scancel", vec![job_id]),
        (SchedulerKind::Slurm, "hold") => ("scontrol", vec!["hold", job_id]),
        (SchedulerKind::Slurm, "release") => ("scontrol", vec!["release", job_id]),
        (SchedulerKind::Pbs, "cancel") => ("qdel", vec![job_id]),
        (SchedulerKind::Pbs, "hold") => ("qhold", vec![job_id]),
        (SchedulerKind::Pbs, "release") => ("qrls", vec![job_id]),
        (SchedulerKind::Unavailable, _) => {
            return Err(AppError::new(
                "SCHEDULER_UNAVAILABLE",
                "No supported scheduler found",
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
            ));
        }
        _ => {
            return Err(AppError::bad_request(
                "INVALID_ACTION",
                format!("Unsupported job action: {action}"),
            ));
        }
    };
    let out = Command::new(program)
        .args(&args)
        .output()
        .map_err(|e| AppError::internal("SCHEDULER_ERROR", e.to_string()))?;
    if !out.status.success() {
        return Err(AppError::internal(
            "SCHEDULER_ERROR",
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn submit_job(
    configured: &str,
    script_path: &Path,
    workdir: &Path,
    extra_args: &[String],
) -> AppResult<String> {
    let kind = detect_scheduler(configured);
    let program = match kind {
        SchedulerKind::Slurm => "sbatch",
        SchedulerKind::Pbs => "qsub",
        SchedulerKind::Unavailable => {
            return Err(AppError::new(
                "SCHEDULER_UNAVAILABLE",
                "No supported scheduler found",
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
            ));
        }
    };
    let mut cmd = Command::new(program);
    cmd.current_dir(workdir);
    for arg in extra_args {
        if arg.contains('\0') {
            return Err(AppError::bad_request("INVALID_ARG", "Argument contains null byte"));
        }
        cmd.arg(arg);
    }
    cmd.arg(script_path);
    let out = cmd
        .output()
        .map_err(|e| AppError::internal("SCHEDULER_ERROR", e.to_string()))?;
    if !out.status.success() {
        return Err(AppError::internal(
            "SCHEDULER_ERROR",
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}
