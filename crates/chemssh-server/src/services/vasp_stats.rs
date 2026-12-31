use std::collections::HashSet;

use serde::Serialize;
use strucio_core::{AseTrajReader, OutcarReader};

use crate::error::AppError;
use crate::security::WorkspaceSecurity;
use crate::services::structure_service::read_vasp_constraint_sources;

#[derive(Debug, Clone, Serialize)]
pub struct QueueVaspStat {
    pub workdir: String,
    pub status: &'static str,
    pub steps: Option<usize>,
    pub steps_source: Option<&'static str>,
    pub fmax: Option<f64>,
    pub fmax_source: Option<&'static str>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct QueueVaspStatsResponse {
    pub items: Vec<QueueVaspStat>,
}

pub fn collect_vasp_stats(
    security: &WorkspaceSecurity,
    workdirs: &[String],
) -> Result<QueueVaspStatsResponse, AppError> {
    let unique = dedupe(workdirs);
    if unique.len() > 500 {
        return Err(AppError::payload_too_large(
            "TOO_MANY_WORKDIRS",
            "一次最多查询 500 个目录",
        ));
    }
    let items = unique
        .into_iter()
        .map(|wd| collect_one(security, &wd))
        .collect();
    Ok(QueueVaspStatsResponse { items })
}

fn collect_one(security: &WorkspaceSecurity, workdir: &str) -> QueueVaspStat {
    let directory = match security.resolve_path(Some(workdir)) {
        Ok(p) => p,
        Err(err) => {
            return QueueVaspStat {
                workdir: workdir.to_string(),
                status: "error",
                steps: None,
                steps_source: None,
                fmax: None,
                fmax_source: None,
                message: err.message,
            };
        }
    };

    let outcar_path = directory.join("OUTCAR");
    let traj_path = directory.join("optimized.traj");
    let mut steps: Option<usize> = None;
    let mut steps_source: Option<&'static str> = None;
    let mut fmax: Option<f64> = None;
    let mut fmax_source: Option<&'static str> = None;
    let mut errors = Vec::new();

    if let Some(raw) = outcar_path.to_str()
        && let Ok(outcar_path) = security.resolve_path(Some(raw))
        && outcar_path.is_file()
    {
        match OutcarReader::open(&outcar_path) {
            Ok(reader) => {
                let n = reader.len();
                if n > 0 {
                    steps = Some(n);
                    steps_source = Some("outcar");
                    if let Ok(mut frame) = reader.read_frame(n - 1) {
                        read_vasp_constraint_sources(security, &outcar_path).apply(&mut frame);
                        if let Some(v) = frame.fmax(true).filter(|v| v.is_finite()) {
                            fmax = Some(v);
                            fmax_source = Some("outcar");
                        }
                    }
                }
            }
            Err(e) => errors.push(format!("OUTCAR: {e}")),
        }
    }

    if (steps.is_none() || fmax.is_none())
        && let Some(raw) = traj_path.to_str()
        && let Ok(traj_path) = security.resolve_path(Some(raw))
        && traj_path.is_file()
    {
        match AseTrajReader::open(&traj_path, None) {
            Ok(reader) => {
                let n = reader.len();
                if steps.is_none() && n > 0 {
                    steps = Some(n);
                    steps_source = Some("traj");
                }
                if fmax.is_none() && n > 0 {
                    if let Ok(vals) = reader.fmax_all(true, None) {
                        if let Some(last) = vals.last().copied().flatten() {
                            fmax = Some(last);
                            fmax_source = Some("traj");
                        }
                    }
                }
            }
            Err(e) => errors.push(format!("optimized.traj: {e}")),
        }
    }

    let message = errors.join("; ");
    match steps {
        None if !message.is_empty() => QueueVaspStat {
            workdir: workdir.to_string(),
            status: "error",
            steps: None,
            steps_source: None,
            fmax: None,
            fmax_source: None,
            message,
        },
        None => QueueVaspStat {
            workdir: workdir.to_string(),
            status: "missing",
            steps: None,
            steps_source: None,
            fmax: None,
            fmax_source: None,
            message: "no OUTCAR or optimized.traj found".to_string(),
        },
        Some(n) => QueueVaspStat {
            workdir: workdir.to_string(),
            status: "ok",
            steps: Some(n),
            steps_source,
            fmax,
            fmax_source,
            message,
        },
    }
}

fn dedupe(workdirs: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for wd in workdirs {
        let trimmed = wd.trim();
        if trimmed.is_empty() || !seen.insert(trimmed.to_string()) {
            continue;
        }
        out.push(trimmed.to_string());
    }
    out
}
