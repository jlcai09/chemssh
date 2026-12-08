"""Scheduler providers and auto-detection helpers."""

from __future__ import annotations

import shutil


def detect_scheduler_type() -> str:
    """Auto-detect available HPC scheduler; prefer Slurm when both Slurm and PBS exist."""
    if shutil.which("squeue") or shutil.which("sbatch"):
        return "slurm"
    if shutil.which("qstat") or shutil.which("qsub"):
        return "pbs"
    return "slurm"


def resolve_scheduler_type(configured_type: str | None) -> str:
    value = (configured_type or "auto").strip().lower()
    if value in {"slurm", "pbs"}:
        return value
    return detect_scheduler_type()
