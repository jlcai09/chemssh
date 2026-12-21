from pathlib import Path

import pytest

from backend.app.core.errors import AppError
from backend.app.core.security import WorkspaceSecurity, validate_job_id, validate_script_name


def test_workspace_security_allows_root_child(tmp_path: Path) -> None:
    security = WorkspaceSecurity(tmp_path)

    assert security.resolve_path("project") == (tmp_path / "project").resolve(strict=False)


def test_workspace_security_blocks_traversal(tmp_path: Path) -> None:
    security = WorkspaceSecurity(tmp_path)

    with pytest.raises(AppError) as exc:
        security.resolve_path("../outside")

    assert exc.value.code == "FORBIDDEN_PATH"


def test_workspace_security_rejects_windows_path_for_posix_workspace() -> None:
    security = WorkspaceSecurity("/data/user/workspace")  # type: ignore[arg-type]

    with pytest.raises(AppError) as exc:
        security.resolve_path("D:\\Git\\chemssh")

    assert exc.value.code == "INVALID_PATH_PLATFORM"


def test_validate_script_name_rejects_shell_fragments() -> None:
    with pytest.raises(AppError):
        validate_script_name("run.sh;rm")

    with pytest.raises(AppError):
        validate_script_name("../run.sh")

    assert validate_script_name("run.sh") == "run.sh"


def test_validate_job_id() -> None:
    assert validate_job_id("123456.batch") == "123456.batch"

    with pytest.raises(AppError):
        validate_job_id("123;rm")


def test_workspace_security_allow_outside_root(tmp_path: Path) -> None:
    root = tmp_path / "root"
    outside = tmp_path / "outside"
    root.mkdir()
    outside.mkdir()

    restricted = WorkspaceSecurity(root)
    assert restricted.allow_outside_root is False
    with pytest.raises(AppError) as exc:
        restricted.resolve_path(str(outside))
    assert exc.value.code == "FORBIDDEN_PATH"
    assert "allow_outside_root: true" in exc.value.message

    unrestricted = WorkspaceSecurity(root, allow_outside_root=True)
    assert unrestricted.allow_outside_root is True
    assert unrestricted.resolve_path(str(outside)) == outside.resolve()
    assert unrestricted.resolve_path("../outside") == outside.resolve()
    assert unrestricted.resolve_path(None) == root.resolve()

    # Cross-platform rejection and child-name validation still remain active.
    with pytest.raises(AppError) as plat_exc:
        WorkspaceSecurity("/data/user/workspace", allow_outside_root=True).resolve_path("D:\\Git\\chemssh")
    assert plat_exc.value.code == "INVALID_PATH_PLATFORM"
    with pytest.raises(AppError):
        unrestricted.resolve_child(str(outside), "../escape")


def test_file_service_allow_outside_root_parent_and_archive(tmp_path: Path) -> None:
    import zipfile
    from backend.app.core.config import Settings, WorkspaceConfig
    from backend.app.services.file_service import FileService

    root = tmp_path / "root"
    outside = tmp_path / "outside"
    root.mkdir()
    outside.mkdir()
    outside_file = outside / "hello.txt"
    outside_file.write_text("hi", encoding="utf-8")

    default_cfg = WorkspaceConfig(root=root)
    assert default_cfg.allow_outside_root is False
    restricted_fs = FileService(Settings(workspace=default_cfg))
    assert restricted_fs.list_dir(str(root)).parent is None
    with pytest.raises(AppError) as exc:
        restricted_fs.list_dir(str(outside))
    assert exc.value.code == "FORBIDDEN_PATH"

    open_fs = FileService(Settings(workspace=WorkspaceConfig(root=root, allow_outside_root=True)))
    assert open_fs.list_dir(str(root)).parent == str(tmp_path.resolve())
    outside_listing = open_fs.list_dir(str(outside))
    assert outside_listing.parent == str(tmp_path.resolve())
    assert [item.name for item in outside_listing.items] == ["hello.txt"]

    archive = open_fs.create_download_archive([str(outside_file)])
    try:
        with zipfile.ZipFile(archive) as zf:
            names = zf.namelist()
            assert names == ["hello.txt"]
    finally:
        archive.unlink(missing_ok=True)

    outside_dir = outside / "traj.tmp.ftraj"
    outside_dir.mkdir()
    (outside_dir / "header.bin").write_bytes(b"FTRAJ001")
    dir_archive = open_fs.create_download_archive([str(outside_dir)])
    try:
        with zipfile.ZipFile(dir_archive) as zf:
            names = set(zf.namelist())
            assert names == {"traj.tmp.ftraj/", "traj.tmp.ftraj/header.bin"}
    finally:
        dir_archive.unlink(missing_ok=True)
