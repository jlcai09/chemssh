from pathlib import Path

import pytest
from pydantic import ValidationError

from backend.app.core.config import Settings, load_settings


def test_log_defaults() -> None:
    settings = Settings()

    assert settings.logs.default_tail_lines == 20
    assert settings.logs.max_tail_lines == 100
    assert settings.logs.max_tail_bytes_mb == 5


def test_server_idle_shutdown_defaults() -> None:
    settings = Settings()

    assert settings.server.idle_shutdown_seconds == 0


def test_client_cache_defaults() -> None:
    settings = Settings()

    assert settings.client_cache.enabled is True
    assert settings.client_cache.directory is None
    assert settings.client_cache.cleanup_offline_days == 14
    assert settings.client_cache.max_file_size_kb == 512


def test_server_idle_shutdown_yaml(tmp_path: Path) -> None:
    config = tmp_path / "config.yaml"
    config.write_text(
        """
server:
  idle_shutdown_seconds: 15
""",
        encoding="utf-8",
    )

    settings = load_settings(config)

    assert settings.server.idle_shutdown_seconds == 15


def test_server_idle_shutdown_is_validated() -> None:
    with pytest.raises(ValidationError):
        Settings(server={"idle_shutdown_seconds": -1})


@pytest.mark.parametrize(
    ("override", "configured", "expected"), [("", True, True), ("   ", True, True), ("0", True, False), ("true", False, True)]
)
def test_debug_environment_override(tmp_path: Path, monkeypatch, override: str, configured: bool, expected: bool) -> None:
    config = tmp_path / "config.yaml"
    config.write_text(f"server:\n  debug: {str(configured).lower()}\n", encoding="utf-8")
    monkeypatch.setenv("CHEMSSH_DEBUG", override)

    assert load_settings(config).server.debug is expected


def test_brotli_defaults() -> None:
    settings = Settings()

    assert settings.compression.brotli.enabled is True
    assert settings.compression.brotli.level == 1


def test_ase_viewer_defaults() -> None:
    settings = Settings()

    assert settings.viewer.ase.enabled is True
    assert settings.viewer.ase.prefer_binary is True
    assert settings.viewer.ase.json_round_digits == 6
    assert settings.viewer.ase.max_atoms == 200_000
    assert settings.viewer.ase.max_frames == 2_000
    assert settings.viewer.ase.binary_chunk_frames == 32


def test_brotli_yaml_accepts_on_off(tmp_path: Path) -> None:
    config = tmp_path / "config.yaml"
    config.write_text(
        """
compression:
  brotli:
    enabled: off
    level: 4
""",
        encoding="utf-8",
    )

    settings = load_settings(config)

    assert settings.compression.brotli.enabled is False
    assert settings.compression.brotli.level == 4


def test_brotli_level_is_validated() -> None:
    with pytest.raises(ValidationError):
        Settings(compression={"brotli": {"level": 12}})


def test_ase_viewer_ranges_are_validated() -> None:
    with pytest.raises(ValidationError):
        Settings(viewer={"ase": {"json_round_digits": 9}})

    with pytest.raises(ValidationError):
        Settings(viewer={"ase": {"binary_chunk_frames": 0}})


def test_legacy_unused_yaml_keys_are_ignored(tmp_path: Path) -> None:
    config = tmp_path / "config.yaml"
    config.write_text(
        """
scheduler:
  type: slurm
  refresh_interval: 10
viewer:
  default_style: stick
  ase:
    max_points_json: 200000
    cache_ttl_minutes: 30
terminal:
  idle_timeout_seconds: 3600
""",
        encoding="utf-8",
    )

    settings = load_settings(config)

    assert settings.scheduler.type == "slurm"
    assert settings.viewer.ase.enabled is True
    assert settings.terminal.enabled is True


def test_scheduler_defaults_and_validation() -> None:
    settings = Settings()
    assert settings.scheduler.type == "auto"

    assert Settings(scheduler={"type": "PBS"}).scheduler.type == "pbs"
    assert Settings(scheduler={"type": " SLURM "}).scheduler.type == "slurm"

    with pytest.raises(ValidationError):
        Settings(scheduler={"type": "lsf"})


def test_scheduler_auto_detection_prefers_slurm_then_pbs(monkeypatch, tmp_path: Path) -> None:
    from fastapi.testclient import TestClient

    from backend.app.dependencies import get_scheduler_provider
    from backend.app.main import create_app
    from backend.app.providers.scheduler import resolve_scheduler_type
    from backend.app.providers.scheduler.pbs import PbsProvider
    from backend.app.providers.scheduler.slurm import SlurmProvider

    available: set[str] = set()
    monkeypatch.setattr(
        "backend.app.providers.scheduler.shutil.which",
        lambda cmd: f"/usr/bin/{cmd}" if cmd in available else None,
    )

    # Neither available -> fallback to slurm
    assert resolve_scheduler_type("auto") == "slurm"

    # Only PBS available -> pbs
    available.update({"qstat", "qsub"})
    assert resolve_scheduler_type("auto") == "pbs"
    settings = Settings(workspace={"root": tmp_path}, scheduler={"type": "auto"})
    assert isinstance(get_scheduler_provider(settings), PbsProvider)
    with TestClient(create_app(settings)) as client:
        assert client.get("/api/system/info").json()["scheduler"] == "pbs"
        assert client.get("/api/system/identity").json()["scheduler"] == "pbs"

    # Both Slurm and PBS available -> prefer slurm
    available.add("squeue")
    assert resolve_scheduler_type("auto") == "slurm"
    assert isinstance(get_scheduler_provider(settings), SlurmProvider)

    # Explicit override always wins regardless of installed commands
    assert resolve_scheduler_type("pbs") == "pbs"
    assert resolve_scheduler_type("slurm") == "slurm"
