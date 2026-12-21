from __future__ import annotations

import os
import errno
import signal
import shutil
import subprocess
import tempfile
import threading
import time
import uuid
import zipfile
from io import BytesIO
from pathlib import Path
from typing import Any

from backend.app.core.config import Settings
from backend.app.core.errors import AppError
from backend.app.core.security import OUTSIDE_ROOT_HINT, WorkspaceSecurity
from backend.app.models.file import (
    ArchiveTools,
    DirectoryListing,
    FileOperationResponse,
    FileReadResponse,
    FileVersion,
    MoveItemRequest,
    TailResponse,
)
from backend.app.providers.filesystem.local_fs import LocalFileSystemProvider, open_regular_file, rename_exact
from backend.app.services.archive_service import (
    ARCHIVE_READ_ERRORS,
    ArchiveFormatUnavailable,
    ArchivePlan,
    archive_name,
    available_extract_suffixes,
    available_formats,
    compress_plan,
    extract_suffix,
    probe_tools,
    safe_extract_archive,
)
from backend.app.services.file_types import IMAGE_EXTENSIONS, detect_preview

ARCHIVE_TIMEOUT_SECONDS = 600


class FileService:
    def __init__(self, settings: Settings) -> None:
        self.settings = settings
        self.security = WorkspaceSecurity(
            settings.workspace.root,
            allow_outside_root=settings.workspace.allow_outside_root,
        )
        self.provider = LocalFileSystemProvider()

    def list_dir(self, raw_path: str | None = None) -> DirectoryListing:
        path = self.security.resolve_path(raw_path)
        listing = self.provider.list_dir(path)
        listing.parent = self._safe_parent(path)
        for item in listing.items:
            if item.link_target is not None:
                try:
                    if self.security.is_allowed(path / item.link_target):
                        continue
                except (OSError, RuntimeError):
                    pass
                item.link_target = None
        return listing

    def file_versions(self, paths: list[str]) -> dict[str, FileVersion | None]:
        versions = {}
        for raw_path in dict.fromkeys(paths):
            try:
                path = self.security.resolve_path(raw_path)
                versions[raw_path] = self.provider.file_version(path) if raw_path.strip() else None
            except (AppError, OSError, RuntimeError, ValueError, OverflowError):
                versions[raw_path] = None
        return versions

    def read_file(self, raw_path: str, *, force: bool = False) -> FileReadResponse:
        path = self.security.resolve_path(raw_path)
        max_bytes = None if force else self.settings.workspace.max_read_size_mb * 1024 * 1024
        content, encoding, size = self.provider.read_text_file(path, max_bytes)
        preview_type, fmt = detect_preview(path, is_dir=False)
        if preview_type == "file":
            preview_type = "text"
        return FileReadResponse(
            path=str(path),
            name=path.name,
            encoding=encoding,
            content=content,
            preview_type=preview_type,
            format=fmt,
            size=size,
        )

    def read_image(self, raw_path: str, *, force: bool = False) -> tuple[bytes, str]:
        path = self.security.resolve_path(raw_path)
        fmt = IMAGE_EXTENSIONS.get(Path(raw_path).suffix.lower())
        if not fmt:
            raise AppError("UNSUPPORTED_IMAGE", "Unsupported image format", 415)
        max_bytes = None if force else self.settings.workspace.max_read_size_mb * 1024 * 1024
        data = self.provider.read_bytes(path, max_bytes, size_error_code="IMAGE_TOO_LARGE")
        if fmt == "tiff":
            from PIL import Image

            try:
                with Image.open(BytesIO(data), formats=["TIFF"]) as image:
                    if image.width * image.height > 32_000_000:
                        raise AppError("IMAGE_TOO_MANY_PIXELS", "TIFF preview exceeds 32 megapixels", 413)
                    output = BytesIO()
                    image.convert("RGBA").save(output, format="PNG")
                    return output.getvalue(), "image/png"
            except Image.DecompressionBombError as exc:
                raise AppError("IMAGE_TOO_MANY_PIXELS", "TIFF preview exceeds 32 megapixels", 413) from exc
            except (OSError, ValueError, SyntaxError, EOFError) as exc:
                raise AppError("INVALID_IMAGE", "Cannot decode TIFF image", 422) from exc
        media_type = {"svg": "image/svg+xml", "ico": "image/x-icon"}.get(fmt, f"image/{fmt}")
        return data, media_type

    def write_file(self, raw_path: str, content: str) -> FileOperationResponse:
        path = self.security.resolve_path(raw_path)
        self.provider.write_text_file(path, content)
        return FileOperationResponse(path=str(path), message="File saved")

    def tail_file(self, raw_path: str, lines: int | None = None) -> TailResponse:
        path = self.security.resolve_path(raw_path)
        if path.suffix.lower() in IMAGE_EXTENSIONS or Path(raw_path).suffix.lower() in IMAGE_EXTENSIONS:
            raise AppError("IMAGE_NOT_TAILABLE", "Use image preview instead of tail for images", 415)
        requested_lines = lines or self.settings.logs.default_tail_lines
        safe_lines = min(max(requested_lines, 1), self.settings.logs.max_tail_lines)
        content, truncated = self.provider.tail_text_file(
            path,
            safe_lines,
            self.settings.logs.max_tail_bytes_mb * 1024 * 1024,
        )
        return TailResponse(path=str(path), lines=safe_lines, content=content, truncated=truncated)

    def delete_path(self, raw_path: str) -> FileOperationResponse:
        if not self.settings.workspace.allow_delete:
            raise AppError("DELETE_DISABLED", "Delete is disabled by configuration", 403)
        path = self.security.resolve_path(raw_path, follow_final_symlink=False)
        if path == self.security.root:
            raise AppError("DELETE_WORKSPACE_ROOT", "Cannot delete workspace root", 400)
        self.provider.delete_path(path)
        return FileOperationResponse(path=str(path), message="Path deleted")

    def rename_path(self, raw_old_path: str, raw_new_path: str) -> FileOperationResponse:
        old_path = self.security.resolve_path(raw_old_path, follow_final_symlink=False)
        new_path = self.security.resolve_path(raw_new_path, follow_final_symlink=False)
        if old_path == self.security.root:
            raise AppError("RENAME_WORKSPACE_ROOT", "Cannot rename workspace root", 400)
        self.provider.rename_path(old_path, new_path)
        return FileOperationResponse(path=str(new_path), message="Path renamed")

    def move_paths(
        self,
        raw_paths: list[str],
        raw_target_directory: str,
        *,
        items: list[MoveItemRequest] | None = None,
    ) -> FileOperationResponse:
        raw_items = items or [MoveItemRequest(path=path) for path in raw_paths]
        if not raw_items:
            raise AppError("NO_PATHS", "移动失败：没有选择要移动的文件或文件夹", 400)

        target_directory = self.security.resolve_path(raw_target_directory)
        if not target_directory.exists():
            raise AppError("DIRECTORY_NOT_FOUND", f"移动失败：目标文件夹不存在：{target_directory}", 404)
        if not target_directory.is_dir():
            raise AppError("NOT_A_DIRECTORY", f"移动失败：目标路径不是文件夹：{target_directory}", 400)

        moves: list[tuple[Path, Path, bool]] = []
        seen_paths: set[Path] = set()
        destination_names: set[str] = set()
        for item in raw_items:
            path = self.security.resolve_path(item.path, follow_final_symlink=False)
            if not os.path.lexists(path):
                raise AppError("PATH_NOT_FOUND", f"移动失败：源路径不存在：{path}", 404)
            if path == self.security.root:
                raise AppError("MOVE_WORKSPACE_ROOT", f"移动失败：不能移动工作区根目录：{path}", 400)
            if path in seen_paths:
                continue
            is_source_dir = not path.is_symlink() and path.is_dir()
            if path == target_directory:
                raise AppError("MOVE_INTO_SELF", f"移动失败：不能把文件夹移动到它自身：{path}", 400)
            if is_source_dir and self._path_contains(path, target_directory):
                raise AppError("MOVE_INTO_SELF", f"移动失败：不能把文件夹移动到它的子文件夹中。源路径：{path}；目标文件夹：{target_directory}", 400)

            target_name = self.security.validate_child_name(item.target_name or path.name, field="target name")
            destination = self.security.resolve_path(target_directory / target_name, follow_final_symlink=False)
            if path == destination:
                raise AppError("MOVE_SAME_PATH", f"移动失败：源位置和目标位置相同：{path}", 400)
            if is_source_dir and self._path_contains(path, destination):
                raise AppError("MOVE_INTO_SELF", f"移动失败：不能把文件夹移动到它自身或它的子文件夹中。源路径：{path}；目标路径：{destination}", 400)
            if target_name in destination_names:
                raise AppError("PATH_EXISTS", f"移动失败：多个源项目会移动成同一个目标名称：{target_name}", 409)
            dest_exists = os.path.lexists(destination)
            if dest_exists and not item.overwrite:
                raise AppError("PATH_EXISTS", f"移动失败：目标位置已存在同名项目：{destination}", 409)
            overwrite = item.overwrite and dest_exists
            is_dest_dir = not destination.is_symlink() and destination.is_dir()
            if overwrite and is_source_dir != is_dest_dir:
                raise AppError("MOVE_TYPE_CONFLICT", f"移动失败：同名项目类型不同，不能覆盖：{destination}", 409)

            destination_names.add(target_name)
            seen_paths.add(path)
            moves.append((path, destination, overwrite))

        destinations = {destination for _, destination, _ in moves}
        for path, _, _ in moves:
            if path in destinations or any(parent in seen_paths or parent in destinations for parent in path.parents):
                raise AppError("MOVE_PATH_OVERLAP", f"移动失败：源项目之间或源项目与目标之间存在重叠：{path}", 409)
        self.provider.move_entries(moves, target_directory)
        return FileOperationResponse(path=str(target_directory), message="Paths moved")

    def copy_paths(
        self,
        raw_paths: list[str],
        raw_target_directory: str,
        *,
        items: list[MoveItemRequest] | None = None,
    ) -> FileOperationResponse:
        raw_items = items or [MoveItemRequest(path=path) for path in raw_paths]
        if not raw_items:
            raise AppError("NO_PATHS", "复制失败：没有选择要复制的文件或文件夹", 400)

        target_directory = self.security.resolve_path(raw_target_directory)
        if not target_directory.exists():
            raise AppError("DIRECTORY_NOT_FOUND", f"复制失败：目标文件夹不存在：{target_directory}", 404)
        if not target_directory.is_dir():
            raise AppError("NOT_A_DIRECTORY", f"复制失败：目标路径不是文件夹：{target_directory}", 400)

        copies: list[tuple[Path, Path, bool]] = []
        seen_paths: set[Path] = set()
        destination_names: set[str] = set()
        for item in raw_items:
            path = self.security.resolve_path(item.path, follow_final_symlink=False)
            if not os.path.lexists(path):
                raise AppError("PATH_NOT_FOUND", f"复制失败：源路径不存在：{path}", 404)
            if path == self.security.root:
                raise AppError("COPY_WORKSPACE_ROOT", f"复制失败：不能复制工作区根目录：{path}", 400)
            if path in seen_paths:
                continue
            is_source_dir = not path.is_symlink() and path.is_dir()
            if is_source_dir and self._path_contains(path, target_directory):
                raise AppError("COPY_INTO_SELF", f"复制失败：不能把文件夹复制到它自身或它的子文件夹中。源路径：{path}；目标文件夹：{target_directory}", 400)

            target_name = self.security.validate_child_name(item.target_name or path.name, field="target name")
            destination = (target_directory / target_name).resolve(strict=False)
            if not self.security.is_allowed(destination):
                raise AppError("FORBIDDEN_PATH", f"复制失败：目标路径超出了工作区范围：{destination}", 403)
            if path == destination:
                raise AppError("COPY_SAME_PATH", f"复制失败：源位置和目标位置相同：{path}", 400)
            if is_source_dir and self._path_contains(path, destination):
                raise AppError("COPY_INTO_SELF", f"复制失败：不能把文件夹复制到它自身或它的子文件夹中。源路径：{path}；目标路径：{destination}", 400)
            if target_name in destination_names:
                raise AppError("PATH_EXISTS", f"复制失败：多个源项目会复制成同一个目标名称：{target_name}", 409)
            destination_exists = os.path.lexists(destination)
            if destination_exists and not item.overwrite:
                raise AppError("PATH_EXISTS", f"复制失败：目标位置已存在同名项目：{destination}", 409)
            overwrite = item.overwrite and destination_exists
            is_dest_dir = not destination.is_symlink() and destination.is_dir()
            if overwrite and is_source_dir != is_dest_dir:
                raise AppError("COPY_TYPE_CONFLICT", f"复制失败：同名项目类型不同，不能覆盖：{destination}", 409)

            destination_names.add(target_name)
            seen_paths.add(path)
            copies.append((path, destination, overwrite))

        for path, destination, overwrite in copies:
            self.provider.copy_path_to(path, destination, overwrite=overwrite)
        return FileOperationResponse(path=str(target_directory), message="Paths copied")

    def make_directory(self, raw_path: str, name: str) -> FileOperationResponse:
        target = self.security.resolve_child(raw_path, name, field="directory name")
        self.provider.make_directory(target)
        return FileOperationResponse(path=str(target), message="Directory created")

    async def save_upload(self, raw_path: str, upload: Any, relative_path: str | None = None) -> FileOperationResponse:
        directory = self.security.resolve_path(raw_path)
        if not directory.exists() or not directory.is_dir():
            raise AppError("DIRECTORY_NOT_FOUND", f"Upload directory not found: {directory}", 404)
        target = self._resolve_upload_target(directory, relative_path or upload.filename)
        max_bytes = self.settings.workspace.max_upload_size_mb * 1024 * 1024
        total = 0

        try:
            target.parent.mkdir(parents=True, exist_ok=True)
            fd = os.open(target, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o666)
            with os.fdopen(fd, "wb") as handle:
                while True:
                    chunk = await upload.read(1024 * 1024)
                    if not chunk:
                        break
                    total += len(chunk)
                    if total > max_bytes:
                        target.unlink(missing_ok=True)
                        raise AppError(
                            "UPLOAD_TOO_LARGE",
                            f"Upload exceeds {self.settings.workspace.max_upload_size_mb} MB",
                            413,
                        )
                    handle.write(chunk)
        except PermissionError as exc:
            raise AppError("PERMISSION_DENIED", f"Cannot upload to: {target}", 403) from exc

        return FileOperationResponse(path=str(target), message="File uploaded")

    def _resolve_upload_target(self, directory: Path, relative_path: str) -> Path:
        normalized = relative_path.replace("\\", "/").strip("/")
        if not normalized:
            raise AppError("INVALID_NAME", "Invalid upload path", 400)

        candidate_path = Path(normalized)
        if candidate_path.is_absolute():
            raise AppError("INVALID_NAME", f"Invalid upload path: {relative_path}", 400)

        parts: list[str] = []
        for part in candidate_path.parts:
            if part in {"", ".", ".."}:
                raise AppError("INVALID_NAME", f"Invalid upload path: {relative_path}", 400)
            parts.append(self.security.validate_child_name(part, field="upload path segment"))

        target = directory.joinpath(*parts).resolve(strict=False)
        if not self.security.is_allowed(target):
            raise AppError("FORBIDDEN_PATH", f"Path is outside workspace root: {relative_path}. {OUTSIDE_ROOT_HINT}", 403)
        if target.exists() and target.is_dir():
            raise AppError("NOT_A_FILE", f"Upload target is a directory: {target}", 400)
        return target

    def resolve_download(self, raw_path: str) -> Path:
        path = self.security.resolve_path(raw_path)
        if not os.path.lexists(path):
            raise AppError("FILE_NOT_FOUND", f"File not found: {path}", 404)
        if not path.is_file():
            raise AppError("NOT_A_FILE", f"Path is not a file: {path}", 400)
        if path.is_symlink():
            raise AppError("UNSUPPORTED_TYPE", f"Cannot download a link: {path}", 400)
        return path

    def create_download_archive(self, raw_paths: list[str]) -> Path:
        if not raw_paths:
            raise AppError("NO_PATHS", "No paths selected", 400)

        paths: list[Path] = []
        seen_paths: set[Path] = set()
        for raw_path in raw_paths:
            path = self.security.resolve_path(raw_path, follow_final_symlink=False)
            if not os.path.lexists(path):
                raise AppError("PATH_NOT_FOUND", f"Path not found: {path}", 404)
            if path.is_symlink():
                continue
            if path in seen_paths:
                continue
            seen_paths.add(path)
            paths.append(path)

        temp_file = tempfile.NamedTemporaryFile(prefix="chemssh-download-", suffix=".zip", delete=False)
        archive_path = Path(temp_file.name)
        temp_file.close()

        root = self.security.root
        added_entries: set[str] = set()
        base_name_counts: dict[str, int] = {}
        for item in paths:
            base_name_counts[item.name] = base_name_counts.get(item.name, 0) + 1

        def archive_entry_name(top_path: Path, entry_path: Path) -> str:
            if base_name_counts.get(top_path.name, 0) == 1:
                return entry_path.relative_to(top_path.parent).as_posix()
            try:
                return entry_path.relative_to(root).as_posix()
            except ValueError:
                anchor_len = len(entry_path.anchor)
                rel = entry_path.as_posix()[anchor_len:].lstrip("/")
                return rel or entry_path.name

        def add_directory(archive: zipfile.ZipFile, top_path: Path, directory: Path) -> None:
            if directory == root:
                return
            arcname = archive_entry_name(top_path, directory).rstrip("/") + "/"
            if arcname in added_entries:
                return
            archive.writestr(arcname, b"")
            added_entries.add(arcname)

        def add_file(archive: zipfile.ZipFile, top_path: Path, file_path: Path) -> None:
            if file_path.is_symlink() or not file_path.is_file():
                return
            arcname = archive_entry_name(top_path, file_path)
            if arcname in added_entries:
                return
            with open_regular_file(file_path) as source, archive.open(arcname, mode="w") as destination:
                shutil.copyfileobj(source, destination, length=1024 * 1024)
            added_entries.add(arcname)

        try:
            with zipfile.ZipFile(archive_path, mode="w", compression=zipfile.ZIP_DEFLATED) as archive:
                for path in paths:
                    if path.is_symlink():
                        continue
                    if path.is_file():
                        add_file(archive, path, path)
                        continue

                    descendants = sorted(path.rglob("*"), key=lambda item: item.as_posix())
                    add_directory(archive, path, path)
                    for descendant in descendants:
                        if descendant.is_symlink():
                            continue
                        if descendant.is_dir():
                            add_directory(archive, path, descendant)
                        elif descendant.is_file():
                            add_file(archive, path, descendant)
        except Exception:
            archive_path.unlink(missing_ok=True)
            raise

        return archive_path

    def archive_tools(self) -> ArchiveTools:
        tools = probe_tools()
        return ArchiveTools(
            tar=tools["tar"],
            zstd=tools["zstd"],
            gzip=tools["gzip"],
            xz=tools["xz"],
            zip=tools["zip"],
            unzip=tools["unzip"],
            seven_zip=tools["7z"],
            formats=available_formats(tools),
            extract_suffixes=available_extract_suffixes(),
        )

    def compress_paths(self, raw_paths: list[str], raw_target_directory: str, fmt: str) -> FileOperationResponse:
        target_directory = self._resolve_directory(raw_target_directory)
        if not raw_paths:
            raise AppError("NO_PATHS", "没有选择要压缩的文件或文件夹", 400)

        tools = probe_tools()
        if fmt not in available_formats(tools):
            raise AppError("ARCHIVE_FORMAT_UNAVAILABLE", f"压缩格式不可用：{fmt}", 400)

        names: list[str] = []
        seen: set[Path] = set()
        for raw_path in raw_paths:
            path = self.security.resolve_path(raw_path)
            if not path.exists():
                raise AppError("PATH_NOT_FOUND", f"源路径不存在：{path}", 404)
            if path == self.security.root:
                raise AppError("ARCHIVE_WORKSPACE_ROOT", "不能压缩工作区根目录", 400)
            if path.parent.resolve(strict=False) != target_directory.resolve(strict=False):
                raise AppError("ARCHIVE_TARGET_MISMATCH", f"只能压缩当前文件夹内的项目：{path}", 400)
            if path in seen:
                continue
            seen.add(path)
            names.append(path.name)

        archive = archive_name(target_directory, fmt, names)
        try:
            with tempfile.TemporaryDirectory(prefix=".chemssh-pack-", dir=target_directory) as scratch:
                plan = compress_plan(fmt, archive, names, uuid.uuid4().hex[:12], Path(scratch).name)
                self._run_archive_plan(plan, target_directory)
        except OSError as exc:
            raise AppError("ARCHIVE_FAILED", "无法创建或发布压缩包", 500) from exc
        return FileOperationResponse(path=str(target_directory / archive), message="Archive created")

    def extract_archive(self, raw_path: str, raw_target_directory: str | None = None) -> FileOperationResponse:
        path = self.security.resolve_path(raw_path, follow_final_symlink=False)
        if not os.path.lexists(path):
            raise AppError("FILE_NOT_FOUND", f"文件不存在：{path}", 404)
        if path.is_symlink() or not path.is_file():
            raise AppError("NOT_A_FILE", f"只能解压文件：{path}", 400)
        target_directory = (
            self._resolve_directory(raw_target_directory) if raw_target_directory else path.parent
        )
        suffix = extract_suffix(path.name)
        if suffix is None:
            raise AppError("ARCHIVE_FORMAT_UNAVAILABLE", f"当前暂不支持安全解压：{path.name}", 400)
        try:
            with tempfile.TemporaryDirectory(prefix=".chemssh-extract-", dir=target_directory) as scratch:
                stage = Path(scratch)
                contents = stage / "contents"
                contents.mkdir()
                safe_extract_archive(path, stage, contents, suffix)
                self._publish_staged_tree(contents, target_directory)
        except ArchiveFormatUnavailable as exc:
            raise AppError("ARCHIVE_FORMAT_UNAVAILABLE", f"没有安全可用的解压工具处理：{path.name}", 400) from exc
        except ARCHIVE_READ_ERRORS as exc:
            raise AppError("ARCHIVE_FAILED", f"无法安全解压：{path.name}。原因：{str(exc)[:300]}", 400) from exc
        return FileOperationResponse(path=str(target_directory), message="Archive extracted")

    def _publish_staged_tree(self, source: Path, destination: Path) -> list[Path]:
        items = sorted(source.iterdir(), key=lambda path: path.name)
        for item in items:
            target = destination / item.name
            if os.path.lexists(target):
                raise AppError("PATH_EXISTS", f"解压目标已存在：{target}", 409)
            if item.is_symlink():
                raise AppError("ARCHIVE_FAILED", f"解压内容包含链接：{item.name}", 400)
        moved: list[Path] = []
        try:
            for item in items:
                target = destination / item.name
                try:
                    rename_exact(item, target)
                except FileExistsError as exc:
                    raise AppError("PATH_EXISTS", f"解压目标已存在：{target}", 409) from exc
                moved.append(target)
        except Exception as publish_error:
            rollback_errors: list[tuple[Path, OSError]] = []
            for target in reversed(moved):
                try:
                    rename_exact(target, source / target.name)
                except OSError as rollback_error:
                    rollback_errors.append((target, rollback_error))
            if rollback_errors:
                details = "; ".join(
                    f"{target.name}: {error}" for target, error in rollback_errors
                )
                raise AppError(
                    "ARCHIVE_ROLLBACK_FAILED",
                    f"解压发布失败且回滚不完整；仍留在目标目录的项目：{details[:500]}",
                    500,
                ) from publish_error
            raise
        return moved

    def _resolve_directory(self, raw_path: str) -> Path:
        directory = self.security.resolve_path(raw_path)
        if not directory.exists():
            raise AppError("DIRECTORY_NOT_FOUND", f"目标文件夹不存在：{directory}", 404)
        if not directory.is_dir():
            raise AppError("NOT_A_DIRECTORY", f"目标路径不是文件夹：{directory}", 400)
        return directory

    def _run_archive_plan(self, plan: ArchivePlan, working_directory: Path) -> None:
        output: str | None = None
        for step in plan.steps:
            self._run_archive_command(step.argv, working_directory)
            if step.output:
                output = step.output
        if output is None or plan.final_name is None:
            raise AppError("ARCHIVE_FAILED", "压缩计划未生成输出文件", 500)
        source = working_directory / output
        if source.is_symlink() or not source.is_file():
            raise AppError("ARCHIVE_FAILED", "压缩工具未生成普通文件", 500)
        target = working_directory / plan.final_name
        try:
            os.link(source, target, follow_symlinks=False)
        except FileExistsError as exc:
            raise AppError("PATH_EXISTS", f"归档目标已存在：{target}", 409) from exc
        except OSError as exc:
            if exc.errno not in (errno.EPERM, errno.EACCES, errno.ENOTSUP, errno.EOPNOTSUPP, errno.EXDEV):
                raise
            try:
                rename_exact(source, target, overwrite=False)
            except FileExistsError as rename_exc:
                raise AppError("PATH_EXISTS", f"归档目标已存在：{target}", 409) from rename_exc
            except OSError as rename_exc:
                if rename_exc.errno in (errno.EINVAL, errno.ENOSYS, errno.ENOTSUP, errno.EXDEV):
                    raise AppError(
                        "ARCHIVE_PUBLISH_UNSUPPORTED",
                        "目标文件系统不支持安全发布归档，请选择支持硬链接或排他重命名的目录",
                        500,
                    ) from rename_exc
                raise

    def _run_archive_command(self, argv: list[str], working_directory: Path) -> None:
        process: subprocess.Popen[bytes] | None = None
        stderr_prefix = bytearray()
        drain_thread: threading.Thread | None = None

        def drain_stderr(stream) -> None:
            with stream:
                while chunk := stream.read(8192):
                    remaining = 4096 - len(stderr_prefix)
                    if remaining > 0:
                        stderr_prefix.extend(chunk[:remaining])

        try:
            deadline = time.monotonic() + ARCHIVE_TIMEOUT_SECONDS
            process = subprocess.Popen(
                argv,
                cwd=str(working_directory),
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
                start_new_session=(os.name == "posix"),
            )
            assert process.stderr is not None
            drain_thread = threading.Thread(target=drain_stderr, args=(process.stderr,), daemon=True)
            drain_thread.start()
            process.wait(timeout=max(0, deadline - time.monotonic()))
            drain_thread.join(timeout=max(0, deadline - time.monotonic()))
            if drain_thread.is_alive():
                raise subprocess.TimeoutExpired(argv, ARCHIVE_TIMEOUT_SECONDS)
        except FileNotFoundError as exc:
            raise AppError("ARCHIVE_TOOL_MISSING", f"找不到命令：{argv[0]}", 400) from exc
        except subprocess.TimeoutExpired as exc:
            if process is not None:
                if os.name == "posix":
                    try:
                        os.killpg(process.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                else:
                    process.kill()
                process.wait()
                if drain_thread is not None:
                    drain_thread.join(timeout=1)
            raise AppError("ARCHIVE_TIMEOUT", f"压缩/解压超时：{argv[0]}", 504) from exc
        except OSError as exc:
            raise AppError("ARCHIVE_FAILED", f"无法运行命令：{argv[0]}", 500) from exc
        if process.returncode != 0:
            detail = stderr_prefix.decode("utf-8", errors="replace").strip()
            raise AppError(
                "ARCHIVE_FAILED",
                f"命令执行失败：{argv[0]}" + (f"。原因：{detail[:500]}" if detail else ""),
                500,
            )

    def _safe_parent(self, path: Path) -> str | None:
        parent = path.parent.resolve(strict=False)
        if parent == path:
            return None
        if not self.security.allow_outside_root and path == self.security.root:
            return None
        if not self.security.is_allowed(parent):
            return None
        return str(parent)

    def _path_contains(self, parent: Path, child: Path) -> bool:
        try:
            child.relative_to(parent)
            return True
        except ValueError:
            return False
