from __future__ import annotations

import getpass
import os
import platform
import sys
from pathlib import Path

from fastapi import APIRouter, Depends

from backend.app import __version__
from backend.app.core.config import Settings
from backend.app.dependencies import get_settings_dependency
from backend.app.models.system import SystemIdentity, SystemInfo
from backend.app.providers.scheduler import resolve_scheduler_type


router = APIRouter(prefix="/system", tags=["system"])


@router.head("/health", include_in_schema=False)
@router.get("/health")
def system_health() -> dict[str, str]:
    return {"status": "ok"}


@router.get("/info", response_model=SystemInfo)
def system_info(settings: Settings = Depends(get_settings_dependency)) -> SystemInfo:
    return SystemInfo(
        username=getpass.getuser(),
        hostname=platform.node(),
        cwd=str(Path.cwd()),
        project_version=__version__,
        python_version=platform.python_version() or sys.version.split()[0],
        scheduler=resolve_scheduler_type(settings.scheduler.type),
        workspace_root=str(settings.workspace.root),
        allow_outside_root=settings.workspace.allow_outside_root,
        max_upload_size_mb=settings.workspace.max_upload_size_mb,
    )


@router.get("/identity", response_model=SystemIdentity)
def system_identity(settings: Settings = Depends(get_settings_dependency)) -> SystemIdentity:
    return SystemIdentity(
        app="chemssh",
        project_version=__version__,
        pid=os.getpid(),
        scheduler=resolve_scheduler_type(settings.scheduler.type),
        workspace_root=str(settings.workspace.root),
        allow_outside_root=settings.workspace.allow_outside_root,
    )
