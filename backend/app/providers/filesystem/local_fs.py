from __future__ import annotations

import ctypes
import errno
import logging
import os
import shutil
import stat
import subprocess
import sys
import tempfile
from contextlib import contextmanager
from datetime import datetime, timezone
from pathlib import Path

from backend.app.core.errors import AppError
from backend.app.models.file import DirectoryListing, FileItem, FileVersion
from backend.app.providers.filesystem.base import FileSystemProvider
from backend.app.services.file_types import detect_preview

logger = logging.getLogger(__name__)


def _mtime_iso(timestamp_ns: int) -> str:
    seconds, nanoseconds = divmod(timestamp_ns, 1_000_000_000)
    return datetime.fromtimestamp(seconds, tz=timezone.utc).replace(microsecond=nanoseconds // 1_000).isoformat()


def _is_windows() -> bool:
    return os.name == "nt"


def _is_real_dir(path: Path) -> bool:
    try:
        info = path.lstat()
    except FileNotFoundError:
        return False
    return stat.S_ISDIR(info.st_mode) and not is_link_like(info)


def is_link_like(info: os.stat_result) -> bool:
    return stat.S_ISLNK(info.st_mode) or bool(
        getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
    )


@contextmanager
def open_directory_fd(path: Path):
    dir_flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    fd = os.open(path.anchor, dir_flags)
    try:
        for component in path.parts[1:]:
            child_fd = os.open(component, dir_flags, dir_fd=fd)
            os.close(fd)
            fd = child_fd
        yield fd
    finally:
        os.close(fd)


@contextmanager
def open_regular_file(path: Path):
    """Open a regular file without following links in an already resolved path."""
    if os.name == "posix" and os.open in os.supports_dir_fd:
        with open_directory_fd(path.parent) as parent_fd:
            fd = os.open(path.name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=parent_fd)
        with os.fdopen(fd, "rb") as handle:
            if not stat.S_ISREG(os.fstat(handle.fileno()).st_mode):
                raise AppError("UNSUPPORTED_TYPE", f"Not a regular file: {path}", 400)
            yield handle
        return

    for parent in path.parents:
        if is_link_like(parent.lstat()):
            raise AppError("UNSUPPORTED_TYPE", f"Not a regular directory: {parent}", 400)
    info = path.lstat()
    if is_link_like(info) or not stat.S_ISREG(info.st_mode):
        raise AppError("UNSUPPORTED_TYPE", f"Not a regular file: {path}", 400)
    with path.open("rb") as handle:
        if not os.path.samestat(info, os.fstat(handle.fileno())):
            raise AppError("UNSUPPORTED_TYPE", f"File changed while opening: {path}", 400)
        yield handle


def rename_exact(source: Path, destination: Path, *, overwrite: bool = False) -> None:
    """Rename rather than interpreting a directory-looking target as a container."""
    if os.name == "nt":
        if overwrite:
            source.replace(destination)
        else:
            source.rename(destination)  # Windows rename does not replace.
        return

    with open_directory_fd(source.parent) as source_fd, open_directory_fd(destination.parent) as destination_fd:
        if overwrite:
            os.replace(source.name, destination.name, src_dir_fd=source_fd, dst_dir_fd=destination_fd)
            return

        libc = ctypes.CDLL(None, use_errno=True)
        if sys.platform.startswith("linux") and hasattr(libc, "renameat2"):
            result = libc.renameat2(source_fd, os.fsencode(source.name), destination_fd, os.fsencode(destination.name), 1)
        elif sys.platform == "darwin" and hasattr(libc, "renameatx_np"):
            result = libc.renameatx_np(source_fd, os.fsencode(source.name), destination_fd, os.fsencode(destination.name), 4)
        else:
            raise OSError(errno.ENOTSUP, "This platform does not provide an exclusive rename")
        if result != 0:
            error = ctypes.get_errno()
            raise OSError(error, os.strerror(error))


class LocalFileSystemProvider(FileSystemProvider):
    def file_version(self, path: Path) -> FileVersion:
        info = path.lstat()
        if is_link_like(info) or not (stat.S_ISREG(info.st_mode) or stat.S_ISDIR(info.st_mode)):
            raise AppError("UNSUPPORTED_TYPE", "Unsupported file type", 400)
        return FileVersion(
            mtime=_mtime_iso(info.st_mtime_ns),
            size=info.st_size if stat.S_ISREG(info.st_mode) else None,
        )

    def list_dir(self, path: Path) -> DirectoryListing:
        if not path.exists():
            raise AppError("DIRECTORY_NOT_FOUND", f"Directory not found: {path}", 404)
        if not path.is_dir():
            raise AppError("NOT_A_DIRECTORY", f"Path is not a directory: {path}", 400)

        entries: list[tuple[bool, str, FileItem]] = []
        try:
            with os.scandir(path) as children:
                for child in children:
                    try:
                        is_link = child.is_symlink()
                    except OSError:
                        continue
                    try:
                        stat = child.stat()
                        link_broken = False
                    except OSError:
                        # A dangling symlink still belongs in the listing, with
                        # its own lstat data, so the user can see and fix it.
                        if not is_link:
                            continue
                        try:
                            stat = child.stat(follow_symlinks=False)
                        except OSError:
                            continue
                        link_broken = True
                    try:
                        is_dir = child.is_dir()
                    except OSError:
                        is_dir = False
                    if link_broken:
                        is_dir = False

                    link_target: str | None = None
                    if is_link:
                        try:
                            link_target = os.readlink(child.path)
                        except OSError:
                            link_target = None

                    child_path = Path(child.path)
                    preview_type, fmt = detect_preview(child_path, is_dir=is_dir)
                    is_flashtraj = is_dir and preview_type == "structure" and fmt == "flashtraj"
                    size = None if is_dir or link_broken else stat.st_size
                    if is_flashtraj:
                        try:
                            with os.scandir(child_path) as parts:
                                size = sum(
                                    part.stat(follow_symlinks=False).st_size
                                    for part in parts if part.is_file(follow_symlinks=False)
                                )
                        except OSError:
                            size = None
                    entries.append(
                        (
                            not is_dir,
                            child.name.lower(),
                            FileItem(
                                name=child.name,
                                path=child.path,
                                type="directory" if is_dir else "file",
                                size=size,
                                mtime=_mtime_iso(stat.st_mtime_ns),
                                extension=child_path.suffix.lower() if not is_dir or is_flashtraj else "",
                                preview_type=preview_type,
                                format=fmt,
                                is_symlink=is_link,
                                link_target=link_target,
                                link_broken=link_broken,
                            ),
                        )
                    )
        except PermissionError as exc:
            raise AppError("PERMISSION_DENIED", f"Cannot list directory: {path}", 403) from exc

        items = [item for _, _, item in sorted(entries, key=lambda entry: (entry[0], entry[1]))]

        return DirectoryListing(
            path=str(path),
            parent=str(path.parent) if path.parent != path else None,
            items=items,
        )

    def read_bytes(self, path: Path, max_bytes: int | None, *, size_error_code: str = "FILE_TOO_LARGE") -> bytes:
        if not os.path.lexists(path):
            raise AppError("FILE_NOT_FOUND", f"File not found: {path}", 404)
        try:
            with open_regular_file(path) as handle:
                size = os.fstat(handle.fileno()).st_size
                if max_bytes is not None and size > max_bytes:
                    raise AppError(
                        size_error_code,
                        f"File is {size} bytes; use tail or download for files larger than {max_bytes} bytes",
                        413,
                    )
                return handle.read(size)
        except IsADirectoryError as exc:
            raise AppError("NOT_A_FILE", f"Path is a directory: {path}", 400) from exc
        except PermissionError as exc:
            raise AppError("PERMISSION_DENIED", f"Cannot read file: {path}", 403) from exc

    def read_text_file(self, path: Path, max_bytes: int | None) -> tuple[str, str, int]:
        data = self.read_bytes(path, max_bytes)
        size = len(data)
        try:
            return data.decode("utf-8"), "utf-8", size
        except UnicodeDecodeError:
            return data.decode("utf-8", errors="replace"), "utf-8-replace", size

    def write_text_file(self, path: Path, content: str) -> None:
        if os.path.lexists(path) and (path.is_symlink() or not path.is_file()):
            raise AppError("NOT_A_FILE", f"Path is a directory: {path}", 400)
        if not path.parent.exists():
            raise AppError("DIRECTORY_NOT_FOUND", f"Parent directory not found: {path.parent}", 404)
        try:
            if os.name == "posix" and os.open in os.supports_dir_fd:
                with open_directory_fd(path.parent) as parent_fd:
                    flags = os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW
                    fd = os.open(path.name, flags, 0o666, dir_fd=parent_fd)
                    if not stat.S_ISREG(os.fstat(fd).st_mode):
                        os.close(fd)
                        raise AppError("UNSUPPORTED_TYPE", f"Not a regular file: {path}", 400)
                    with os.fdopen(fd, "wb") as handle:
                        handle.write(content.encode("utf-8"))
            else:
                for parent in path.parents:
                    if is_link_like(parent.lstat()):
                        raise AppError("UNSUPPORTED_TYPE", f"Not a regular directory: {parent}", 400)
                if os.path.lexists(path) and is_link_like(path.lstat()):
                    raise AppError("UNSUPPORTED_TYPE", f"Not a regular file: {path}", 400)
                path.write_bytes(content.encode("utf-8"))
        except PermissionError as exc:
            raise AppError("PERMISSION_DENIED", f"Cannot write file: {path}", 403) from exc

    def tail_text_file(self, path: Path, lines: int, max_bytes: int) -> tuple[str, bool]:
        if not os.path.lexists(path):
            raise AppError("FILE_NOT_FOUND", f"File not found: {path}", 404)
        if lines <= 0:
            return "", False

        block_size = 8192
        chunks: list[bytes] = []
        total_bytes = 0
        newline_count = 0
        truncated = False
        try:
            with open_regular_file(path) as handle:
                handle.seek(0, os.SEEK_END)
                remaining = handle.tell()
                while remaining > 0:
                    read_size = min(block_size, remaining)
                    remaining -= read_size
                    handle.seek(remaining)
                    chunk = handle.read(read_size)
                    chunks.append(chunk)
                    total_bytes += len(chunk)
                    newline_count += chunk.count(b"\n")
                    if newline_count >= lines:
                        break
                    if total_bytes >= max_bytes:
                        truncated = True
                        break
        except PermissionError as exc:
            raise AppError("PERMISSION_DENIED", f"Cannot read file: {path}", 403) from exc

        data = b"".join(reversed(chunks))
        raw_lines = data.splitlines()[-lines:]
        text = b"\n".join(raw_lines).decode("utf-8", errors="replace")
        if data.endswith(b"\n") and raw_lines:
            text += "\n"
        return text, truncated

    def delete_path(self, path: Path) -> None:
        """删除文件或目录，使用 lstat() 防止 TOCTOU 符号链接攻击。"""
        try:
            stat_info = path.lstat()
        except FileNotFoundError:
            raise AppError("PATH_NOT_FOUND", f"Path not found: {path}", 404)
        except OSError as exc:
            raise AppError("DELETE_FAILED", f"Cannot access path: {path} - {exc}", 500) from exc

        try:
            if stat.S_ISLNK(stat_info.st_mode):
                path.unlink()
            elif stat.S_ISREG(stat_info.st_mode):
                path.unlink()
            elif stat.S_ISDIR(stat_info.st_mode):
                self._native_rm_tree(path)
            else:
                raise AppError("UNSUPPORTED_TYPE", f"Cannot delete path of type {stat_info.st_mode}: {path}", 400)
        except PermissionError as exc:
            raise AppError("PERMISSION_DENIED", f"Cannot delete path: {path}", 403) from exc
        except OSError as exc:
            raise AppError("DELETE_FAILED", self._delete_error_message(path, self._os_error_reason(exc)), 500) from exc

    def _native_rm_tree(self, path: Path) -> None:
        if _is_windows():
            shutil.rmtree(path)
            return

        rm = shutil.which("rm")
        if rm:
            command = [rm, "-rf", "--", str(path)]
            try:
                result = subprocess.run(command, capture_output=True, text=True, check=False)
            except PermissionError as exc:
                raise AppError("PERMISSION_DENIED", f"Cannot delete path: {path}", 403) from exc
            if result.returncode != 0:
                reason = result.stderr.strip() or result.stdout.strip() or f"rm command exited with {result.returncode}"
                raise AppError("DELETE_FAILED", self._delete_error_message(path, reason), 500)
            return

        shutil.rmtree(path)

    def _delete_error_message(self, path: Path, reason: str) -> str:
        reason_label = reason.strip() or "unknown error"
        return f"Cannot delete path: {path}. Reason: {reason_label}"

    def rename_path(self, old_path: Path, new_path: Path) -> None:
        if not os.path.lexists(old_path):
            raise AppError("PATH_NOT_FOUND", f"Path not found: {old_path}", 404)
        if os.path.lexists(new_path):
            raise AppError("PATH_EXISTS", f"Target already exists: {new_path}", 409)
        if not new_path.parent.exists():
            raise AppError("DIRECTORY_NOT_FOUND", f"Parent directory not found: {new_path.parent}", 404)
        try:
            rename_exact(old_path, new_path)
        except FileExistsError as exc:
            raise AppError("PATH_EXISTS", f"Target already exists: {new_path}", 409) from exc
        except PermissionError as exc:
            raise AppError("PERMISSION_DENIED", f"Cannot rename path: {old_path}", 403) from exc
        except OSError as exc:
            raise AppError("RENAME_FAILED", f"Cannot rename path: {old_path}: {self._os_error_reason(exc)}", 500) from exc

    def move_paths(self, paths: list[Path], target_directory: Path) -> None:
        if not paths:
            raise AppError("NO_PATHS", "移动失败：没有选择要移动的文件或文件夹", 400)
        if not target_directory.exists():
            raise AppError("DIRECTORY_NOT_FOUND", f"移动失败：目标文件夹不存在：{target_directory}", 404)
        if not _is_real_dir(target_directory):
            raise AppError("NOT_A_DIRECTORY", f"移动失败：目标不是文件夹：{target_directory}", 400)

        self.move_entries([(path, target_directory / path.name, False) for path in paths], target_directory)

    def move_entries(self, entries: list[tuple[Path, Path, bool]], target_directory: Path) -> None:
        journal: list[tuple[Path, Path]] = []
        backup: Path | None = None

        def move(source: Path, destination: Path) -> None:
            self._native_mv(source, destination, force=False)
            journal.append((destination, source))

        def save(path: Path) -> Path:
            nonlocal backup
            if backup is None:
                backup = Path(tempfile.mkdtemp(prefix=".chemssh-move-", dir=target_directory))
            saved = backup / str(len(journal))
            move(path, saved)
            return saved

        def apply(source: Path, destination: Path, overwrite: bool) -> None:
            if not os.path.lexists(source):
                raise AppError("PATH_NOT_FOUND", f"移动失败：源路径不存在：{source}", 404)
            if overwrite and os.path.lexists(destination):
                source_is_dir = _is_real_dir(source)
                if source_is_dir != _is_real_dir(destination):
                    raise AppError("MOVE_TYPE_CONFLICT", f"移动失败：同名项目类型不同，不能覆盖：{destination}", 409)
                if source_is_dir:
                    for child in sorted(source.iterdir()):
                        apply(child, destination / child.name, True)
                    if any(save(source).iterdir()):
                        raise AppError("MOVE_FAILED", f"移动期间源文件夹发生变化：{source}", 409)
                    return
                save(destination)
            move(source, destination)

        rollback_failed = False
        operation_error: BaseException | None = None
        rollback_errors: list[BaseException] = []
        succeeded = False
        try:
            for source, destination, overwrite in entries:
                apply(source, destination, overwrite)
            succeeded = True
        except BaseException as exc:
            operation_error = exc
            for source, destination in reversed(journal):
                try:
                    rename_exact(source, destination)
                except BaseException as rollback_exc:
                    rollback_failed = True
                    rollback_errors.append(rollback_exc)
                    logger.exception("Cannot restore move from %s to %s", source, destination)
            if rollback_failed:
                detail = f"。恢复目录：{backup}" if backup else ""
                raise AppError("MOVE_ROLLBACK_FAILED", f"移动失败，部分项目无法恢复{detail}", 500) from exc
        finally:
            if backup is not None and not rollback_failed:
                shutil.rmtree(backup, ignore_errors=True)
        if operation_error is not None:
            if isinstance(operation_error, (KeyboardInterrupt, SystemExit, GeneratorExit)):
                raise operation_error
            exc = operation_error
            if isinstance(exc, AppError):
                raise exc
            if isinstance(exc, PermissionError):
                raise AppError("PERMISSION_DENIED", "移动失败：权限不足", 403) from exc
            if isinstance(exc, OSError):
                raise AppError("MOVE_FAILED", f"移动失败：{self._os_error_reason(exc)}", 500) from exc
            raise exc

    def move_path_to(self, path: Path, destination: Path, *, overwrite: bool = False) -> None:
        if not _is_real_dir(destination.parent):
            raise AppError("DIRECTORY_NOT_FOUND", f"移动失败：目标文件夹不存在：{destination.parent}", 404)
        self.move_entries([(path, destination, overwrite)], destination.parent)

    def _native_mv(self, source: Path, destination: Path, *, force: bool) -> None:
        try:
            rename_exact(source, destination, overwrite=force)
        except FileExistsError as exc:
            raise AppError("PATH_EXISTS", f"移动失败：目标位置已存在同名项目：{destination}", 409) from exc
        except PermissionError as exc:
            raise AppError("PERMISSION_DENIED", self._move_error_message([source], destination, "权限不足，无法执行移动操作"), 403) from exc
        except OSError as exc:
            reason = "跨文件系统移动不受支持，请先复制再删除" if exc.errno == errno.EXDEV else self._os_error_reason(exc)
            raise AppError("MOVE_FAILED", self._move_error_message([source], destination, reason), 500) from exc

    def _move_error_message(self, sources: list[Path], destination: Path, reason: str) -> str:
        source_label = "、".join(str(path) for path in sources[:3])
        if len(sources) > 3:
            source_label = f"{source_label} 等 {len(sources)} 个项目"
        reason_label = reason.strip() or "未知错误"
        return f"移动失败：无法将「{source_label}」移动到「{destination}」。原因：{reason_label}"

    def copy_path_to(self, path: Path, destination: Path, *, overwrite: bool = False) -> None:
        if not os.path.lexists(path):
            raise AppError("PATH_NOT_FOUND", f"复制失败：源路径不存在：{path}", 404)
        if not _is_real_dir(destination.parent):
            raise AppError("DIRECTORY_NOT_FOUND", f"复制失败：目标文件夹不存在：{destination.parent}", 404)
        if os.path.lexists(destination):
            if not overwrite:
                raise AppError("PATH_EXISTS", f"复制失败：目标位置已存在同名项目：{destination}", 409)
            self._merge_or_replace_copy(path, destination)
            return
        self._copy_new_path(path, destination)

    def _merge_or_replace_copy(self, source: Path, destination: Path) -> None:
        if _is_real_dir(source):
            if not _is_real_dir(destination):
                raise AppError("COPY_TYPE_CONFLICT", f"复制失败：不能用文件夹覆盖同名文件：{destination}", 409)
            try:
                children = sorted(source.iterdir(), key=lambda item: item.name.lower())
            except PermissionError as exc:
                raise AppError("PERMISSION_DENIED", f"复制失败：权限不足，无法读取源文件夹内容：{source}", 403) from exc
            for child in children:
                if not is_link_like(child.lstat()):
                    self.copy_path_to(child, destination / child.name, overwrite=True)
            return

        if _is_real_dir(destination):
            raise AppError("COPY_TYPE_CONFLICT", f"复制失败：不能用文件覆盖同名文件夹：{destination}", 409)
        self._copy_new_path(source, destination, overwrite=True)

    def _copy_new_path(self, source: Path, destination: Path, *, overwrite: bool = False) -> None:
        try:
            info = source.lstat()
            if is_link_like(info):
                raise AppError("UNSUPPORTED_TYPE", f"Cannot copy a link: {source}", 400)
            if stat.S_ISDIR(info.st_mode):
                destination.mkdir()
                for child in sorted(source.iterdir()):
                    if not is_link_like(child.lstat()):
                        self.copy_path_to(child, destination / child.name)
                return
            with open_regular_file(source) as input_file:
                if not overwrite:
                    with destination.open("xb") as output_file:
                        shutil.copyfileobj(input_file, output_file)
                    return
                with tempfile.TemporaryDirectory(prefix=".chemssh-copy-", dir=destination.parent) as staging:
                    staged = Path(staging) / "file"
                    with staged.open("xb") as output_file:
                        shutil.copyfileobj(input_file, output_file)
                    rename_exact(staged, destination, overwrite=True)
        except FileExistsError as exc:
            raise AppError("PATH_EXISTS", f"复制失败：目标位置已存在同名项目：{destination}", 409) from exc
        except PermissionError as exc:
            raise AppError("PERMISSION_DENIED", self._copy_error_message([source], destination, "权限不足，无法执行复制操作"), 403) from exc
        except OSError as exc:
            raise AppError("COPY_FAILED", self._copy_error_message([source], destination, self._os_error_reason(exc)), 500) from exc

    def _copy_error_message(self, sources: list[Path], destination: Path, reason: str) -> str:
        source_label = "、".join(str(path) for path in sources[:3])
        if len(sources) > 3:
            source_label = f"{source_label} 等 {len(sources)} 个项目"
        reason_label = reason.strip() or "未知错误"
        return f"复制失败：无法将「{source_label}」复制到「{destination}」。原因：{reason_label}"

    def _os_error_reason(self, exc: OSError) -> str:
        if exc.strerror:
            return exc.strerror
        return str(exc) or "文件系统返回未知错误"

    def make_directory(self, path: Path) -> None:
        if os.path.lexists(path):
            raise AppError("PATH_EXISTS", f"Path already exists: {path}", 409)
        try:
            path.mkdir(parents=False)
        except PermissionError as exc:
            raise AppError("PERMISSION_DENIED", f"Cannot create directory: {path}", 403) from exc
