from pathlib import Path

import os
import pytest

from backend.app.core.config import Settings, WorkspaceConfig
from backend.app.core.errors import AppError
from backend.app.providers.filesystem.local_fs import LocalFileSystemProvider
from backend.app.services.file_service import FileService


def _make_symlink(target: Path, link: Path) -> None:
    try:
        os.symlink(target, link)
    except (OSError, NotImplementedError) as exc:  # Windows without the privilege
        pytest.skip(f"symlinks are unavailable: {exc}")


def test_list_dir_marks_symlinks_and_keeps_dangling_ones(tmp_path: Path) -> None:
    (tmp_path / "file.txt").write_text("x", encoding="utf-8")
    (tmp_path / "dir").mkdir()
    _make_symlink(tmp_path / "file.txt", tmp_path / "link-file")
    _make_symlink(tmp_path / "dir", tmp_path / "link-dir")
    _make_symlink(tmp_path / "missing", tmp_path / "link-broken")

    items = {item.name: item for item in LocalFileSystemProvider().list_dir(tmp_path).items}

    assert items["file.txt"].is_symlink is False
    assert items["file.txt"].link_target is None

    assert items["link-file"].type == "file"
    assert items["link-file"].is_symlink is True
    assert items["link-file"].link_broken is False
    assert items["link-file"].link_target == str(tmp_path / "file.txt")

    # A link to a directory stays enterable.
    assert items["link-dir"].type == "directory"
    assert items["link-dir"].is_symlink is True
    assert items["link-dir"].link_broken is False

    # A dangling link is listed instead of silently skipped.
    assert items["link-broken"].is_symlink is True
    assert items["link-broken"].link_broken is True
    assert items["link-broken"].size is None
    assert items["link-broken"].link_target == str(tmp_path / "missing")


def _make_file_service(root: Path, *, allow_outside_root: bool = False) -> FileService:
    settings = Settings(
        workspace=WorkspaceConfig(
            root=root,
            allow_outside_root=allow_outside_root,
            allow_delete=True,
        )
    )
    return FileService(settings)


def test_restricted_listing_hides_external_link_target(tmp_path: Path) -> None:
    workspace = tmp_path / "ws"
    workspace.mkdir()
    outside = tmp_path / "outside.txt"
    outside.touch()
    _make_symlink(outside, workspace / "link")

    item = _make_file_service(workspace).list_dir().items[0]
    assert item.is_symlink
    assert item.link_target is None

    item = _make_file_service(workspace, allow_outside_root=True).list_dir().items[0]
    assert item.link_target == str(outside)


def test_delete_symlink_removes_link_only_and_handles_dangling(tmp_path: Path) -> None:
    workspace = tmp_path / "ws"
    workspace.mkdir()
    outside = tmp_path / "outside"
    outside.mkdir()

    src_file = workspace / "source.txt"
    src_file.write_text("keep me", encoding="utf-8")
    src_dir = workspace / "source-dir"
    src_dir.mkdir()
    (src_dir / "nested.txt").write_text("keep nested", encoding="utf-8")
    outside_file = outside / "secret.txt"
    outside_file.write_text("outside target", encoding="utf-8")

    link_file = workspace / "link-file"
    link_dir = workspace / "link-dir"
    link_broken = workspace / "link-broken"
    link_outside = workspace / "link-outside"
    link_outside_dir = workspace / "link-outside-dir"

    _make_symlink(src_file, link_file)
    _make_symlink(src_dir, link_dir)
    _make_symlink(workspace / "does-not-exist", link_broken)
    _make_symlink(outside_file, link_outside)
    _make_symlink(outside, link_outside_dir)

    service = _make_file_service(workspace)

    # Deleting a file symlink must unlink only the symlink, preserving the target.
    result = service.delete_path(str(link_file))
    assert result.path == str(link_file)
    assert not os.path.lexists(link_file)
    assert src_file.read_text(encoding="utf-8") == "keep me"

    # Deleting a directory symlink must unlink only the symlink, preserving the directory.
    service.delete_path(str(link_dir))
    assert not os.path.lexists(link_dir)
    assert (src_dir / "nested.txt").read_text(encoding="utf-8") == "keep nested"

    # Deleting a dangling symlink must succeed instead of raising PATH_NOT_FOUND.
    service.delete_path(str(link_broken))
    assert not os.path.lexists(link_broken)

    # Deleting a symlink inside workspace pointing outside must remove only the link.
    service.delete_path(str(link_outside))
    assert not os.path.lexists(link_outside)
    assert outside_file.read_text(encoding="utf-8") == "outside target"

    # Deleting a file *through* a symlinked parent pointing outside must still be forbidden.
    with pytest.raises(AppError) as exc_info:
        service.delete_path(str(link_outside_dir / "secret.txt"))
    assert exc_info.value.code == "FORBIDDEN_PATH"
    assert outside_file.exists()


def test_rename_and_move_symlinks_preserve_targets(tmp_path: Path) -> None:
    workspace = tmp_path / "ws"
    workspace.mkdir()
    target_dir = workspace / "dest"
    target_dir.mkdir()

    src_file = workspace / "source.txt"
    src_file.write_text("original", encoding="utf-8")

    link_file = workspace / "link-file"
    link_broken = workspace / "link-broken"
    _make_symlink(src_file, link_file)
    _make_symlink(workspace / "missing", link_broken)

    service = _make_file_service(workspace)

    renamed_file = workspace / "link-file-renamed"
    renamed_broken = workspace / "link-broken-renamed"
    service.rename_path(str(link_file), str(renamed_file))
    service.rename_path(str(link_broken), str(renamed_broken))

    assert src_file.exists()
    assert not os.path.lexists(link_file)
    assert renamed_file.is_symlink()
    assert renamed_file.read_text(encoding="utf-8") == "original"
    assert renamed_broken.is_symlink()

    service.move_paths([str(renamed_file), str(renamed_broken)], str(target_dir))
    assert src_file.exists()
    assert (target_dir / "link-file-renamed").is_symlink()
    assert (target_dir / "link-broken-renamed").is_symlink()
