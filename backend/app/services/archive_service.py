from __future__ import annotations

import gzip
import lzma
import os
import shutil
import stat
import struct
import tarfile
import zipfile
from dataclasses import dataclass
from pathlib import Path
from typing import BinaryIO

try:
    from compression import zstd  # Python 3.14+
except ImportError:
    from backports import zstd

from backend.app.providers.filesystem.local_fs import open_regular_file

# Archive created next to the selected entries. A single entry keeps its own
# name; several entries share this placeholder. `_new` keeps being appended so
# an existing file is never overwritten.
ARCHIVE_PREFIX = "archive"
ARCHIVE_NEW_STEM = "_new"

FORMAT_SUFFIXES: dict[str, str] = {
    "tar.zst": ".tar.zst",
    "tar.gz": ".tar.gz",
    "tar.xz": ".tar.xz",
    "tar": ".tar",
    "zip": ".zip",
    "7z": ".7z",
}

# Every tar format needs tar to bundle files and folders together; the
# compressor is what actually shrinks the tarball. zip and 7z pack on their own.
FORMAT_TOOLS: dict[str, tuple[str, ...]] = {
    "tar.zst": ("tar", "zstd"),
    "tar.gz": ("tar", "gzip"),
    "tar.xz": ("tar", "xz"),
    "tar": ("tar",),
    "zip": ("zip",),
    "7z": ("7z",),
}

PROBE_TOOLS = ("tar", "zstd", "gzip", "xz", "zip", "unzip", "7z")

# Longest suffixes first: `.tar.gz` must win over `.gz`.
EXTRACT_SUFFIXES = (
    ".tar.zst", ".tzst", ".tar.gz", ".tgz", ".tar.xz", ".txz",
    ".tar", ".zst", ".gz", ".xz", ".zip", ".7z",
)

ZSTD_LEVEL = "-1"
MAX_ARCHIVE_ENTRIES = 100_000
MAX_ARCHIVE_EXPANDED_BYTES = 10 * 1024 * 1024 * 1024
MAX_ARCHIVE_PATH_DEPTH = 64
COPY_CHUNK_BYTES = 1024 * 1024
# A decompressed tar contains headers and padding in addition to the payload.
MAX_TAR_STREAM_OVERHEAD_BYTES = 128 * 1024 * 1024


class ArchiveFormatUnavailable(ValueError):
    pass


def extract_suffix(name: str) -> str | None:
    lower = name.lower()
    return next((suffix for suffix in EXTRACT_SUFFIXES if lower.endswith(suffix) and len(lower) > len(suffix)), None)


def available_extract_suffixes() -> list[str]:
    try:
        import py7zr  # noqa: F401
    except (ImportError, OSError):
        return [suffix for suffix in EXTRACT_SUFFIXES if suffix != ".7z"]
    return list(EXTRACT_SUFFIXES)


def _safe_member_parts(name: str, *, is_directory: bool) -> tuple[str, ...]:
    normalized = name.replace("\\", "/")
    if not normalized or normalized.startswith("/") or "\x00" in normalized:
        raise ValueError("Archive contains an invalid path")
    normalized = normalized.removeprefix("./")
    if is_directory:
        normalized = normalized.removesuffix("/")
    if (not normalized or normalized == ".") and is_directory:
        return ()
    parts = tuple(part for part in normalized.split("/") if part not in ("", "."))
    if not parts or len(parts) > MAX_ARCHIVE_PATH_DEPTH or any(part == ".." or ":" in part for part in parts):
        raise ValueError("Archive contains an unsafe path")
    if os.name == "nt" and any(
        part.endswith((" ", ".")) or any(c in '<>"|?*' or ord(c) < 32 for c in part)
        or Path(part).is_reserved() for part in parts
    ):
        raise ValueError("Archive contains an unsafe Windows path")
    return parts


def _reserve_size(size: int, remaining: list[int]) -> None:
    if size < 0:
        raise ValueError("Archive member has an invalid size")
    remaining[0] -= size
    if remaining[0] < 0:
        raise ValueError("Archive expanded size limit exceeded")


def _open_member(target: Path) -> BinaryIO:
    target.parent.mkdir(parents=True, exist_ok=True)
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0)
    fd = os.open(target, flags, 0o600)
    return os.fdopen(fd, "wb")


def _write_member(target: Path, source: BinaryIO, size: int, remaining: list[int]) -> None:
    _reserve_size(size, remaining)
    with _open_member(target) as output:
        copied = 0
        while copied < size:
            chunk = source.read(min(COPY_CHUNK_BYTES, size - copied))
            if not chunk:
                raise ValueError("Archive member ended unexpectedly")
            output.write(chunk)
            copied += len(chunk)


def safe_extract_zip(archive_path: Path | BinaryIO, destination: Path) -> None:
    count = 0
    total = [MAX_ARCHIVE_EXPANDED_BYTES]
    with zipfile.ZipFile(archive_path) as archive:
        for info in archive.infolist():
            count += 1
            if count > MAX_ARCHIVE_ENTRIES:
                raise ValueError("Archive entry limit exceeded")
            mode = info.external_attr >> 16
            file_type = stat.S_IFMT(mode)
            if info.external_attr & stat.FILE_ATTRIBUTE_REPARSE_POINT or file_type not in (0, stat.S_IFREG, stat.S_IFDIR):
                raise ValueError("Archive contains a link or special file")
            is_directory = info.is_dir() or bool(info.external_attr & stat.FILE_ATTRIBUTE_DIRECTORY) or file_type == stat.S_IFDIR
            if file_type == stat.S_IFREG and is_directory:
                raise ValueError("Archive contains inconsistent file type metadata")
            if is_directory and info.file_size:
                raise ValueError("Archive directory contains unexpected data")
            parts = _safe_member_parts(info.orig_filename, is_directory=is_directory)
            if not parts:
                if is_directory:
                    continue
                raise ValueError("Archive contains an unsafe path")
            target = destination.joinpath(*parts)
            if is_directory:
                target.mkdir(parents=True, exist_ok=True)
            else:
                with archive.open(info) as source:
                    _write_member(target, source, info.file_size, total)


def safe_extract_tar(archive_path: Path | BinaryIO, destination: Path, mode: str = "r:*") -> None:
    count = 0
    total = [MAX_ARCHIVE_EXPANDED_BYTES]
    options = {"name": archive_path} if isinstance(archive_path, Path) else {"fileobj": archive_path}
    with tarfile.open(mode=mode, **options) as archive:
        for member in archive:
            count += 1
            if count > MAX_ARCHIVE_ENTRIES:
                raise ValueError("Archive entry limit exceeded")
            # tar -C directory . records the archive root as a directory entry.
            parts = _safe_member_parts(member.name, is_directory=member.isdir())
            if not parts:
                if member.isdir():
                    continue
                raise ValueError("Archive contains an unsafe path")
            if not (member.isfile() or member.isdir()):
                raise ValueError("Archive contains a link or special file")
            target = destination.joinpath(*parts)
            if member.isdir():
                target.mkdir(parents=True, exist_ok=True)
            else:
                source = archive.extractfile(member)
                if source is None:
                    raise ValueError("Archive member cannot be read")
                with source:
                    _write_member(target, source, member.size, total)


def _write_stream(target: Path, source: BinaryIO, limit: int) -> None:
    remaining = [limit]
    with _open_member(target) as output:
        while chunk := source.read(min(COPY_CHUNK_BYTES, remaining[0] + 1)):
            _reserve_size(len(chunk), remaining)
            output.write(chunk)


def _safe_extract_7z(source: BinaryIO, destination: Path) -> None:
    try:
        import py7zr
        from py7zr.io import Py7zIO, WriterFactory
    except (ImportError, OSError) as exc:
        raise ArchiveFormatUnavailable("The safe 7z reader is unavailable") from exc

    class MemberWriter(Py7zIO):
        def __init__(self, output: BinaryIO, expected: int) -> None:
            self.output = output
            self.expected = expected
            self.written = 0

        def write(self, data: bytes | bytearray) -> int:
            if self.written + len(data) > self.expected:
                raise ValueError("Archive member exceeds its declared size")
            self.written += self.output.write(data)
            return len(data)

        def read(self, size: int | None = None) -> bytes:
            raise OSError("Archive member is write only")

        def seekable(self) -> bool:
            return False

        def seek(self, offset: int, whence: int = 0) -> int:
            raise OSError("Archive member is not seekable")

        def flush(self) -> None:
            self.output.flush()

        def size(self) -> int:
            return self.written

        def close(self) -> None:
            self.output.close()
            if self.written != self.expected:
                raise ValueError("Archive member ended unexpectedly")

    members: dict[str, tuple[Path, int]] = {}

    class StagedWriterFactory(WriterFactory):
        def create(self, filename: str) -> Py7zIO:
            # Never use the decoder-supplied filename to address the filesystem.
            member = members.pop(filename, None)
            if member is None:
                raise ValueError("Archive yielded an unvalidated member")
            target, size = member
            return MemberWriter(_open_member(target), size)

    try:
        # Passing a file object disables py7zr's per-folder parallel extraction.
        with py7zr.SevenZipFile(source, mode="r", blocksize=COPY_CHUNK_BYTES, max_extract_size=MAX_ARCHIVE_EXPANDED_BYTES) as archive:
            if archive.needs_password():
                raise ValueError("Encrypted archives are not supported")
            if len(archive.files) > MAX_ARCHIVE_ENTRIES:
                raise ValueError("Archive entry limit exceeded")
            remaining = [MAX_ARCHIVE_EXPANDED_BYTES]
            seen: set[Path] = set()
            selected = []
            for entry in archive.files:
                # Raw Windows attributes are needed even when extracting on POSIX.
                attributes = entry.file_properties().get("attributes") or 0
                directory = entry.is_directory
                if (
                    attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT or entry.is_symlink
                    or entry.st_fmt not in (None, stat.S_IFDIR if directory else stat.S_IFREG)
                    or not (directory or entry.is_file)
                ):
                    raise ValueError("Archive contains a link or special file")
                if directory and entry.uncompressed:
                    raise ValueError("Archive directory contains unexpected data")
                if directory and entry.filename in {".", "./"}:
                    continue
                parts = _safe_member_parts(entry.filename, is_directory=directory)
                target = destination.joinpath(*parts)
                if target in seen:
                    raise ValueError("Archive contains duplicate members")
                seen.add(target)
                if directory:
                    target.mkdir(parents=True, exist_ok=True)
                    continue
                _reserve_size(entry.uncompressed, remaining)
                # py7zr's factory key is the host-native Path converted to POSIX.
                key = (destination / Path(entry.filename)).as_posix()
                members[key] = (target, entry.uncompressed)
                selected.append(entry.filename)
            if selected:
                archive.extract(path=destination, targets=selected, factory=StagedWriterFactory())
                if members:
                    raise ValueError("Archive did not yield every validated member")
    except (py7zr.exceptions.ArchiveError, py7zr.exceptions.PasswordRequired,
            EOFError, IndexError, KeyError, OverflowError, struct.error, TypeError) as exc:
        raise ValueError("Invalid or unsupported 7z archive") from exc


def safe_extract_archive(path: Path, stage: Path, destination: Path, suffix: str) -> None:
    with open_regular_file(path) as source:
        if suffix == ".zip":
            safe_extract_zip(source, destination)
        elif suffix == ".tar":
            safe_extract_tar(source, destination, "r:")
        elif suffix == ".7z":
            _safe_extract_7z(source, destination)
        else:
            if suffix in {".gz", ".tar.gz", ".tgz"}:
                stream = gzip.GzipFile(fileobj=source)
            elif suffix in {".xz", ".tar.xz", ".txz"}:
                stream = lzma.LZMAFile(source)
            elif suffix in {".zst", ".tar.zst", ".tzst"}:
                stream = zstd.ZstdFile(source, options={zstd.DecompressionParameter.window_log_max: 27})
            else:
                raise ArchiveFormatUnavailable("Unsupported archive suffix")

            with stream:
                if suffix in {".gz", ".xz", ".zst"}:
                    parts = _safe_member_parts(path.name[:-len(suffix)], is_directory=False)
                    if len(parts) != 1:
                        raise ValueError("Invalid single-stream output filename")
                    _write_stream(destination / parts[0], stream, MAX_ARCHIVE_EXPANDED_BYTES)
                else:
                    # Read to EOF before parsing, so truncated compressed streams
                    # fail and tar metadata/padding are also covered by a cap.
                    temporary = stage / "payload.tar"
                    _write_stream(temporary, stream, MAX_ARCHIVE_EXPANDED_BYTES + MAX_TAR_STREAM_OVERHEAD_BYTES)
                    safe_extract_tar(temporary, destination, "r:")


ARCHIVE_READ_ERRORS = (zipfile.BadZipFile, tarfile.TarError, zstd.ZstdError, lzma.LZMAError,
                       EOFError, ValueError, OSError, NotImplementedError, RuntimeError)


@dataclass(frozen=True)
class ArchiveStep:
    """One command of a plan; `cleanup` is a file the step creates and leaves behind."""

    argv: list[str]
    cleanup: str | None = None
    output: str | None = None


@dataclass(frozen=True)
class ArchivePlan:
    steps: list[ArchiveStep]
    final_name: str | None = None

    def cleanup_paths(self) -> list[str]:
        return list(dict.fromkeys(step.cleanup for step in self.steps if step.cleanup))


def probe_tools() -> dict[str, bool]:
    return {name: shutil.which(name) is not None for name in PROBE_TOOLS}


def available_formats(tools: dict[str, bool]) -> list[str]:
    return [fmt for fmt, needed in FORMAT_TOOLS.items() if all(tools.get(tool) for tool in needed)]


def archive_stem(names: list[str]) -> str:
    """Base name for a generated archive.

    Compressing a single entry keeps its original name so the result is
    recognizable; bundling several entries falls back to the placeholder.
    """
    if len(names) == 1 and names[0]:
        return names[0]
    return ARCHIVE_PREFIX


def archive_name(directory: Path, fmt: str, names: list[str]) -> str:
    suffix = FORMAT_SUFFIXES.get(fmt)
    if suffix is None:
        raise KeyError(fmt)
    stem = archive_stem(names)
    while os.path.lexists(directory / f"{stem}{suffix}"):
        stem += ARCHIVE_NEW_STEM
    return f"{stem}{suffix}"


def temporary_tar_name(token: str) -> str:
    return f".chemssh-archive-{token}.tar"


def compress_plan(fmt: str, archive: str, names: list[str], token: str, stage: str = "") -> ArchivePlan:
    # All compressors write to a unique, private output. The service atomically
    # publishes it only after every command succeeds.
    prefix = f"{stage}/" if stage else ""
    output = f"{prefix}.chemssh-output-{token}{FORMAT_SUFFIXES[fmt]}"
    # Keep user-controlled names from being parsed as options by zip/7z (and
    # make the intended relative-path semantics explicit for every tool).
    members = [name if name.startswith("./") else f"./{name}" for name in names]
    if fmt == "tar.zst":
        # zstd is driven directly instead of through `tar --use-compress-program`:
        # bsdtar does not pass `-d` when extracting, GNU tar does, and the
        # two-step form behaves the same on both. -1 is zstd's cheapest level.
        temporary = prefix + temporary_tar_name(token)
        return ArchivePlan(
            steps=[
                ArchiveStep(["tar", "-cf", temporary, "--", *members], cleanup=temporary),
                ArchiveStep(["zstd", ZSTD_LEVEL, "-f", temporary, "-o", output], output=output),
            ],
            final_name=archive,
        )
    if fmt == "tar.gz":
        return ArchivePlan([ArchiveStep(["tar", "-czf", output, "--", *members], output=output)], archive)
    if fmt == "tar.xz":
        return ArchivePlan([ArchiveStep(["tar", "-cJf", output, "--", *members], output=output)], archive)
    if fmt == "tar":
        return ArchivePlan([ArchiveStep(["tar", "-cf", output, "--", *members], output=output)], archive)
    if fmt == "zip":
        return ArchivePlan([ArchiveStep(["zip", "-r", output, "--", *members], output=output)], archive)
    if fmt == "7z":
        return ArchivePlan([ArchiveStep(["7z", "a", "-y", output, "--", *members], output=output)], archive)
    raise KeyError(fmt)


def extract_suffix_supported(name: str) -> bool:
    """True when the name looks like an archive, regardless of installed tools."""
    return extract_suffix(name) is not None
