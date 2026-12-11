import sys
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile
import tarfile
import pytest

from backend.app.services.archive_service import (
    ArchiveFormatUnavailable,
    archive_name,
    archive_stem,
    available_extract_suffixes,
    available_formats,
    compress_plan,
    extract_suffix,
    extract_suffix_supported,
    safe_extract_archive,
    safe_extract_tar,
    safe_extract_zip,
    temporary_tar_name,
)

ALL_TOOLS = {"tar": True, "zstd": True, "gzip": True, "xz": True, "zip": True, "unzip": True, "7z": True}
TAR_ONLY = {"tar": True, "zstd": False, "gzip": False, "xz": False}


def test_available_formats_follow_installed_tools() -> None:
    assert available_formats(ALL_TOOLS) == ["tar.zst", "tar.gz", "tar.xz", "tar", "zip", "7z"]
    assert available_formats(TAR_ONLY) == ["tar"]
    assert available_formats({"tar": True, "zstd": True, "gzip": False, "xz": False}) == ["tar.zst", "tar"]
    assert available_formats({"tar": False, "zstd": True, "gzip": True, "xz": True}) == []
    # zip and 7z pack without tar; unzip alone cannot create anything.
    assert available_formats({"zip": True, "unzip": True, "7z": True}) == ["zip", "7z"]
    assert available_formats({"unzip": True}) == []


def test_7z_extraction_is_unavailable_without_optional_reader(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setitem(sys.modules, "py7zr", None)
    suffixes = available_extract_suffixes()
    assert ".7z" not in suffixes
    assert {".zip", ".tar.gz", ".tar.zst"} <= set(suffixes)
    assert "7z" in available_formats(ALL_TOOLS)

    archive_path = tmp_path / "archive.7z"
    archive_path.touch()
    with pytest.raises(ArchiveFormatUnavailable, match="safe 7z reader is unavailable"):
        safe_extract_archive(archive_path, tmp_path, tmp_path / "out", ".7z")


def test_7z_extraction_works_with_optional_reader(tmp_path: Path) -> None:
    py7zr = pytest.importorskip("py7zr")
    assert ".7z" in available_extract_suffixes()
    archive_path = tmp_path / "archive.7z"
    with py7zr.SevenZipFile(archive_path, "w") as archive:
        archive.writestr("content", "nested/file.txt")
    output = tmp_path / "out"
    output.mkdir()
    safe_extract_archive(archive_path, tmp_path, output, ".7z")
    assert (output / "nested/file.txt").read_text(encoding="utf-8") == "content"


def test_archive_stem_uses_original_name_for_single_selection() -> None:
    assert archive_stem(["notes.txt"]) == "notes.txt"
    assert archive_stem(["data"]) == "data"
    assert archive_stem(["a.txt", "b.txt"]) == "archive"
    assert archive_stem([]) == "archive"


def test_archive_name_uses_selection_name_and_never_overwrites(tmp_path: Path) -> None:
    selection = ["a.txt", "sub"]
    assert archive_name(tmp_path, "tar.gz", selection) == "archive.tar.gz"

    (tmp_path / "archive.tar.gz").write_text("x", encoding="utf-8")
    assert archive_name(tmp_path, "tar.gz", selection) == "archive_new.tar.gz"

    (tmp_path / "archive_new.tar.gz").write_text("x", encoding="utf-8")
    assert archive_name(tmp_path, "tar.gz", selection) == "archive_new_new.tar.gz"

    # Other formats keep their own suffix.
    assert archive_name(tmp_path, "tar.zst", selection) == "archive.tar.zst"

    (tmp_path / "archive.tar.zst").symlink_to(tmp_path / "missing")
    assert archive_name(tmp_path, "tar.zst", selection) == "archive_new.tar.zst"


def test_archive_name_uses_original_name_for_single_selection(tmp_path: Path) -> None:
    assert archive_name(tmp_path, "tar.gz", ["notes.txt"]) == "notes.txt.tar.gz"

    (tmp_path / "notes.txt.tar.gz").write_text("x", encoding="utf-8")
    assert archive_name(tmp_path, "tar.gz", ["notes.txt"]) == "notes.txt_new.tar.gz"

    # A single folder also keeps its name.
    assert archive_name(tmp_path, "tar", ["data"]) == "data.tar"


def test_compress_plans() -> None:
    plan = compress_plan("tar", "archive.tar", ["a.txt", "-b.txt"], "t0")
    assert [step.argv for step in plan.steps] == [["tar", "-cf", ".chemssh-output-t0.tar", "--", "./a.txt", "./-b.txt"]]
    assert plan.final_name == "archive.tar"
    assert plan.cleanup_paths() == []

    assert [step.argv for step in compress_plan("tar.gz", "archive.tar.gz", ["a"], "t0").steps] == [
        ["tar", "-czf", ".chemssh-output-t0.tar.gz", "--", "./a"]
    ]
    assert [step.argv for step in compress_plan("tar.xz", "archive.tar.xz", ["a"], "t0").steps] == [
        ["tar", "-cJf", ".chemssh-output-t0.tar.xz", "--", "./a"]
    ]
    assert [step.argv for step in compress_plan("zip", "archive.zip", ["a.txt", "-b.txt"], "t0").steps] == [
        ["zip", "-r", ".chemssh-output-t0.zip", "--", "./a.txt", "./-b.txt"]
    ]
    assert [step.argv for step in compress_plan("7z", "archive.7z", ["a", "sub"], "t0").steps] == [
        ["7z", "a", "-y", ".chemssh-output-t0.7z", "--", "./a", "./sub"]
    ]


def test_tar_zst_compression_is_two_step_with_lowest_level() -> None:
    plan = compress_plan("tar.zst", "archive.tar.zst", ["a", "b"], "tok")
    temporary = temporary_tar_name("tok")
    assert [step.argv for step in plan.steps] == [
        ["tar", "-cf", temporary, "--", "./a", "./b"],
        ["zstd", "-1", "-f", temporary, "-o", ".chemssh-output-tok.tar.zst"],
    ]
    # The intermediate tarball is removed after the run.
    assert plan.cleanup_paths() == [temporary]
    assert plan.final_name == "archive.tar.zst"


def test_compress_plan_normalizes_option_like_member_names() -> None:
    plan = compress_plan("zip", "archive.zip", ["-danger", "./-nested"], "t0")
    assert plan.steps[0].argv[-2:] == ["./-danger", "./-nested"]


@pytest.mark.parametrize("suffix", [".tar.zst", ".tzst", ".tar.gz", ".tgz", ".tar.xz", ".txz",
    ".tar", ".zst", ".gz", ".xz", ".zip", ".7z"])
def test_extract_suffix_is_case_insensitive_and_prefers_compound_formats(suffix: str) -> None:
    assert extract_suffix("archive" + suffix.upper()) == suffix


def test_safe_zip_extraction_rejects_traversal(tmp_path: Path) -> None:
    archive_path = tmp_path / "bad.zip"
    with ZipFile(archive_path, "w", ZIP_DEFLATED) as archive:
        archive.writestr("../escape.txt", "no")
    with pytest.raises(ValueError, match="unsafe path"):
        safe_extract_zip(archive_path, tmp_path / "out")
    assert not (tmp_path / "escape.txt").exists()


def test_safe_zip_extraction_skips_only_the_dot_root_directory(tmp_path: Path) -> None:
    archive_path = tmp_path / "root.zip"
    with ZipFile(archive_path, "w") as archive:
        archive.writestr("./", "")
        archive.writestr("./nested/file.txt", "ok")
    output = tmp_path / "out"
    output.mkdir()
    safe_extract_zip(archive_path, output)
    assert (output / "nested/file.txt").read_text(encoding="utf-8") == "ok"


def test_safe_zip_extraction_accepts_directory_entries_with_trailing_slash(tmp_path: Path) -> None:
    archive_path = tmp_path / "directory.zip"
    with ZipFile(archive_path, "w") as archive:
        archive.writestr("sub/", "")
        archive.writestr("sub/inner.txt", "ok")
    output = tmp_path / "out"
    output.mkdir()
    safe_extract_zip(archive_path, output)
    assert (output / "sub/inner.txt").read_text(encoding="utf-8") == "ok"


def test_safe_tar_extraction_accepts_dot_prefixed_files_and_directories(tmp_path: Path) -> None:
    from io import BytesIO

    archive_path = tmp_path / "dot-prefix.tar"
    with tarfile.open(archive_path, "w") as archive:
        directory = tarfile.TarInfo("./sub/")
        directory.type = tarfile.DIRTYPE
        archive.addfile(directory)
        info = tarfile.TarInfo("./sub/inner.txt")
        data = b"ok"
        info.size = len(data)
        archive.addfile(info, BytesIO(data))
    output = tmp_path / "out"
    output.mkdir()
    safe_extract_tar(archive_path, output)
    assert (output / "sub/inner.txt").read_bytes() == b"ok"


@pytest.mark.parametrize("member", ["../escape", "sub/../escape", "./../escape"])
def test_safe_zip_extraction_rejects_traversal_with_dot_segments(tmp_path: Path, member: str) -> None:
    archive_path = tmp_path / "bad-dot.zip"
    with ZipFile(archive_path, "w") as archive:
        archive.writestr(member, "no")
    with pytest.raises(ValueError, match="unsafe path"):
        safe_extract_zip(archive_path, tmp_path / "out")
    assert not (tmp_path / "escape").exists()


def test_safe_tar_extraction_rejects_symlinks(tmp_path: Path) -> None:
    archive_path = tmp_path / "bad.tar"
    with tarfile.open(archive_path, "w") as archive:
        info = tarfile.TarInfo("link")
        info.type = tarfile.SYMTYPE
        info.linkname = "../../outside"
        archive.addfile(info)
    with pytest.raises(ValueError, match="link or special"):
        safe_extract_tar(archive_path, tmp_path / "out")


def test_safe_tar_extraction_rejects_regular_file_named_root(tmp_path: Path) -> None:
    archive_path = tmp_path / "bad-root.tar"
    with tarfile.open(archive_path, "w") as archive:
        archive.addfile(tarfile.TarInfo("."))
    with pytest.raises(ValueError, match="unsafe path"):
        safe_extract_tar(archive_path, tmp_path / "out")


def test_safe_zip_extraction_enforces_expanded_size_limit(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    import backend.app.services.archive_service as service

    archive_path = tmp_path / "large.zip"
    with ZipFile(archive_path, "w", ZIP_DEFLATED) as archive:
        archive.writestr("large.txt", "x" * 16)
    monkeypatch.setattr(service, "MAX_ARCHIVE_EXPANDED_BYTES", 8)
    with pytest.raises(ValueError, match="expanded size limit"):
        safe_extract_zip(archive_path, tmp_path / "out")


def test_safe_extract_archive_supports_new_compressed_tar_suffixes(tmp_path: Path) -> None:
    import gzip
    import lzma
    import backend.app.services.archive_service as service

    for suffix, opener in ((".tar.gz", gzip.open), (".tar.xz", lzma.open)):
        archive_path = tmp_path / f"bundle{suffix}"
        payload = tmp_path / "payload.tar"
        with tarfile.open(payload, "w") as archive:
            info = tarfile.TarInfo("nested.txt")
            data = b"new suffix path"
            info.size = len(data)
            from io import BytesIO

            archive.addfile(info, BytesIO(data))
        with payload.open("rb") as source, opener(archive_path, "wb") as output:
            output.write(source.read())

        stage = tmp_path / f"stage{suffix}"
        destination = stage / "contents"
        destination.mkdir(parents=True)
        service.safe_extract_archive(archive_path, stage, destination, suffix)
        assert (destination / "nested.txt").read_bytes() == b"new suffix path"


def test_extract_suffix_detection_ignores_tool_availability() -> None:
    assert extract_suffix_supported("archive.tar.zst") is True
    assert extract_suffix_supported("notes.txt.gz") is True
    assert extract_suffix_supported("archive.zip") is True
    assert extract_suffix_supported("ARCHIVE.7Z") is True
    assert extract_suffix_supported("notes.txt") is False
    assert extract_suffix_supported(".gz") is False
