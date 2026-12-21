from io import BytesIO
import json
import errno
import os
import shutil
import tarfile
from pathlib import Path
import subprocess
from zipfile import ZipFile

import pytest
from fastapi.testclient import TestClient

from backend.app import __version__
from backend.app.core.config import BrotliConfig, CompressionConfig, PluginsConfig, SchedulerConfig, SecurityConfig, Settings, WorkspaceConfig
from backend.app.main import create_app
from backend.app.providers.scheduler import pbs as pbs_provider
from backend.app.providers.scheduler import slurm as slurm_provider


def make_client(root: Path, scheduler: str = "slurm") -> TestClient:
    settings = Settings(workspace=WorkspaceConfig(root=root), scheduler=SchedulerConfig(type=scheduler))
    return TestClient(create_app(settings))


def test_file_listing_mtime_preserves_subsecond_precision(tmp_path: Path) -> None:
    path = tmp_path / "preview.txt"
    path.write_text("first", encoding="utf-8")
    first_ns = 1_765_000_000_123_456_000
    os.utime(path, ns=(first_ns, first_ns))
    client = make_client(tmp_path)

    first = client.get("/api/files/list", params={"path": str(tmp_path)}).json()
    first_item = next(item for item in first["items"] if item["name"] == path.name)

    path.write_text("other", encoding="utf-8")
    second_ns = first_ns + 1_000
    os.utime(path, ns=(second_ns, second_ns))
    second = client.get("/api/files/list", params={"path": str(tmp_path)}).json()
    second_item = next(item for item in second["items"] if item["name"] == path.name)

    assert first_item["mtime"] != second_item["mtime"]


def test_file_versions_are_bounded_and_match_listing(tmp_path: Path) -> None:
    root = tmp_path / "workspace"
    root.mkdir()
    source = root / "preview.txt"
    source.write_text("example", encoding="utf-8")
    outside = tmp_path / "outside.txt"
    outside.write_text("private", encoding="utf-8")
    client = make_client(root)
    item = client.get("/api/files/list").json()["items"][0]
    url = "/api/files/versions"
    paths = [item["path"], "missing", "../outside.txt", item["path"]]
    result = client.post(url, json={"paths": paths})
    assert result.status_code == 200
    assert result.json() == {
        item["path"]: {"mtime": item["mtime"], "size": item["size"]},
        "missing": None, "../outside.txt": None,
    }
    source.unlink()
    assert client.post(url, json={"paths": paths}).json()[item["path"]] is None
    for invalid in ([], ["a"] * 129):
        assert client.post(url, json={"paths": invalid}).status_code == 422


def test_file_versions_resolve_links_inside_workspace(tmp_path: Path) -> None:
    root = tmp_path / "workspace"
    root.mkdir()
    (root / "source").write_text("text", encoding="utf-8")
    try:
        (root / "inside").symlink_to(root / "source")
        (root / "outside").symlink_to(tmp_path, target_is_directory=True)
    except OSError:
        pytest.skip("symlinks unavailable")
    result = make_client(root).post("/api/files/versions", json={"paths": ["inside", "source", "outside"]}).json()
    assert result["inside"] == result["source"]
    assert result["inside"]["size"] == 4
    assert result["outside"] is None


def test_ase_pdb_format_alias(tmp_path: Path) -> None:
    path = tmp_path / "water.pdb"
    path.write_text(
        "CRYST1   15.645   15.645   15.645  90.00  90.00  90.00 P 1           1\n"
        "HETATM    1  O   HOH A   1       8.778   2.164   2.770  1.00  0.00           O\n"
        "HETATM    2  H1  HOH A   1       9.702   2.207   3.018  1.00  0.00           H\n"
        "HETATM    3  H2  HOH A   1       8.728   1.433   2.154  1.00  0.00           H\n"
        "END\n",
        encoding="utf-8",
    )
    client = make_client(tmp_path)
    params = {"path": str(path), "format": "pdb"}

    frame = client.get("/api/structures/ase/frame", params={**params, "index": 0})
    assert frame.status_code == 200, frame.text
    assert frame.json()["symbols"] == ["O", "H", "H"]

    chunk = client.get("/api/structures/ase/frames", params={**params, "start": 0, "count": 1})
    assert chunk.status_code == 200, chunk.text
    assert len(chunk.json()["frames"]) == 1

    preview = client.get("/api/structures/ase/preview", params=params)
    assert preview.status_code == 200, preview.text
    assert preview.json()["format"] == "pdb"
    assert preview.json()["n_atoms"] == 3


def test_ase_lammps_data_format_alias(tmp_path: Path) -> None:
    path = tmp_path / "water.lammps"
    path.write_text(
        "Water structure\n\n"
        "3 atoms\n"
        "2 atom types\n\n"
        "0.0 8.0 xlo xhi\n"
        "0.0 8.0 ylo yhi\n"
        "0.0 8.0 zlo zhi\n\n"
        "Masses\n\n"
        "1 1.008\n"
        "2 15.999\n\n"
        "Atoms # atomic\n\n"
        "1 2 0.0 0.0 0.0\n"
        "2 1 0.96 0.0 0.0\n"
        "3 1 -0.24 0.93 0.0\n",
        encoding="utf-8",
    )
    client = make_client(tmp_path)
    params = {"path": str(path), "format": "lammps-data"}

    preview = client.get("/api/structures/ase/preview", params=params)
    assert preview.status_code == 200, preview.text
    assert preview.json()["n_atoms"] == 3
    assert preview.json()["format"] == "lammps-data"

    frame = client.get("/api/structures/ase/frame", params={**params, "index": 0})
    assert frame.status_code == 200, frame.text
    assert frame.json()["symbols"] == ["O", "H", "H"]

    chunk = client.get("/api/structures/ase/frames", params={**params, "start": 0, "count": 1})
    assert chunk.status_code == 200, chunk.text
    assert len(chunk.json()["frames"]) == 1


def test_ase_lammps_extension_uses_lammps_data_reader(tmp_path: Path) -> None:
    path = tmp_path / "water.lammps"
    path.write_text(
        "Water structure\n\n"
        "3 atoms\n"
        "2 atom types\n\n"
        "0.0 8.0 xlo xhi\n"
        "0.0 8.0 ylo yhi\n"
        "0.0 8.0 zlo zhi\n\n"
        "Masses\n\n"
        "1 1.008\n"
        "2 15.999\n\n"
        "Atoms # atomic\n\n"
        "1 2 0.0 0.0 0.0\n"
        "2 1 0.96 0.0 0.0\n"
        "3 1 -0.24 0.93 0.0\n",
        encoding="utf-8",
    )
    client = make_client(tmp_path)

    preview = client.get("/api/structures/ase/preview", params={"path": str(path)})
    assert preview.status_code == 200, preview.text
    assert preview.json()["n_atoms"] == 3
    assert preview.json()["format"] == "lammps-data"


def make_client_with_compression(root: Path, enabled: bool = True, level: int = 1) -> TestClient:
    settings = Settings(
        workspace=WorkspaceConfig(root=root),
        compression=CompressionConfig(brotli=BrotliConfig(enabled=enabled, level=level)),
    )
    return TestClient(create_app(settings))


def make_client_with_read_limit(root: Path, max_read_size_mb: int) -> TestClient:
    settings = Settings(workspace=WorkspaceConfig(root=root, max_read_size_mb=max_read_size_mb))
    return TestClient(create_app(settings))


def make_client_with_token(root: Path, token: str = "test-secret") -> TestClient:
    settings = Settings(
        workspace=WorkspaceConfig(root=root),
        security=SecurityConfig(enable_token=True, token=token),
    )
    return TestClient(create_app(settings))


def test_openapi_uses_project_version(tmp_path: Path) -> None:
    client = make_client(tmp_path)

    response = client.get("/openapi.json")

    assert response.status_code == 200
    assert response.json()["info"]["version"] == __version__


def test_token_auth_protects_api_requests(tmp_path: Path) -> None:
    client = make_client_with_token(tmp_path)

    missing = client.get("/api/system/info")
    bad = client.get("/api/system/info", headers={"Authorization": "Bearer wrong"})
    good = client.get("/api/system/info", headers={"Authorization": "Bearer test-secret"})
    cookie_good = client.get("/api/files/list")
    query_good = TestClient(client.app).get("/api/system/identity", params={"token": "test-secret"})

    assert missing.status_code == 401
    assert missing.json()["error"]["code"] == "AUTH_REQUIRED"
    assert bad.status_code == 401
    assert good.status_code == 200
    assert "chemssh_token=" in good.headers.get("set-cookie", "")
    assert cookie_good.status_code == 200
    assert query_good.status_code == 200


def test_token_auth_401_includes_cors_headers_for_allowed_origin(tmp_path: Path) -> None:
    client = make_client_with_token(tmp_path)

    # Simulate a cross-origin request from a whitelisted origin
    response = client.get(
        "/api/system/info",
        headers={"Origin": "http://127.0.0.1:5173"},
    )
    assert response.status_code == 401
    assert response.headers.get("access-control-allow-origin") == "http://127.0.0.1:5173"
    assert response.headers.get("access-control-allow-credentials") == "true"


@pytest.mark.parametrize("allowed", [False, True])
def test_identity_reports_workspace_policy(tmp_path: Path, allowed: bool) -> None:
    settings = Settings(workspace=WorkspaceConfig(root=tmp_path, allow_outside_root=allowed))
    client = TestClient(create_app(settings))
    for endpoint in ("identity", "info"):
        assert client.get(f"/api/system/{endpoint}").json()["allow_outside_root"] is allowed


def test_system_info_and_file_roundtrip(tmp_path: Path) -> None:
    client = make_client(tmp_path)
    sample = tmp_path / "sample.xyz"
    sample.write_text("1\nwater\nH 0 0 0\n", encoding="utf-8")

    system = client.get("/api/system/info")
    assert system.status_code == 200
    assert system.json()["project_version"] == __version__
    assert system.json()["workspace_root"] == str(tmp_path.resolve())

    identity = client.get("/api/system/identity")
    assert identity.status_code == 200
    assert identity.json()["app"] == "chemssh"
    assert identity.json()["project_version"] == __version__
    assert identity.json()["workspace_root"] == str(tmp_path.resolve())

    listing = client.get("/api/files/list")
    assert listing.status_code == 200
    assert listing.json()["items"][0]["preview_type"] == "structure"

    read = client.get("/api/files/read", params={"path": str(sample)})
    assert read.status_code == 200
    assert read.json()["format"] == "xyz"

    write = client.post(
        "/api/files/write",
        json={"path": str(tmp_path / "input.inp"), "content": "alpha=1\n"},
    )
    assert write.status_code == 200
    assert (tmp_path / "input.inp").read_text(encoding="utf-8") == "alpha=1\n"


def test_file_read_can_force_large_preview(tmp_path: Path) -> None:
    client = make_client_with_read_limit(tmp_path, max_read_size_mb=0)
    sample = tmp_path / "large.txt"
    sample.write_bytes(b"large file\n")

    blocked = client.get("/api/files/read", params={"path": str(sample)})
    forced = client.get("/api/files/read", params={"path": str(sample), "force": True})

    assert blocked.status_code == 413
    assert blocked.json()["error"]["code"] == "FILE_TOO_LARGE"
    assert forced.status_code == 200
    assert forced.json()["content"] == "large file\n"


def test_image_preview_and_large_file_confirmation(tmp_path: Path) -> None:
    image = tmp_path / "OUTCAR.png"
    png = bytes.fromhex("89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000b49444154789c636000020000050001a5f645400000000049454e44ae426082")
    image.write_bytes(png)
    client = make_client_with_read_limit(tmp_path, max_read_size_mb=1)

    listing = client.get("/api/files/list").json()
    assert listing["items"][0]["preview_type"] == "image"
    response = client.get("/api/files/image", params={"path": str(image)})
    assert response.status_code == 200
    assert response.content == png
    assert response.headers["content-type"] == "image/png"
    assert response.headers["cache-control"] == "no-store"
    assert response.headers["x-content-type-options"] == "nosniff"
    assert "sandbox" in response.headers["content-security-policy"]

    limited = make_client_with_read_limit(tmp_path, max_read_size_mb=0)
    blocked = limited.get("/api/files/image", params={"path": str(image)})
    forced = limited.get("/api/files/image", params={"path": str(image), "force": True})
    assert blocked.status_code == 413
    assert blocked.json()["error"]["code"] == "IMAGE_TOO_LARGE"
    assert forced.status_code == 200


def test_svg_preview_has_svg_media_type_and_workspace_safety(tmp_path: Path) -> None:
    svg = tmp_path / "drawing.svg"
    svg.write_text('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><circle cx="5" cy="5" r="4"/></svg>', encoding="utf-8")
    client = make_client(tmp_path)

    response = client.get("/api/files/image", params={"path": str(svg)})
    assert response.status_code == 200
    assert response.headers["content-type"] == "image/svg+xml"
    assert response.content.startswith(b"<svg")
    outside = client.get("/api/files/image", params={"path": str(tmp_path.parent / "missing.svg")})
    assert outside.status_code == 403


def test_tiff_preview_is_converted_to_png(tmp_path: Path) -> None:
    from PIL import Image

    tiff = tmp_path / "image.tiff"
    Image.new("RGB", (2, 2), color=(10, 20, 30)).save(tiff, format="TIFF")

    response = make_client(tmp_path).get("/api/files/image", params={"path": str(tiff)})
    assert response.status_code == 200
    assert response.headers["content-type"] == "image/png"
    assert response.content.startswith(bytes.fromhex("89504e470d0a1a0a"))


def test_brotli_compresses_json_when_client_accepts_br(tmp_path: Path) -> None:
    client = make_client_with_compression(tmp_path)
    response = client.get("/api/system/info", headers={"Accept-Encoding": "br"})

    assert response.status_code == 200
    assert response.headers["content-encoding"] == "br"
    assert "accept-encoding" in response.headers["vary"].lower()
    assert response.json()["workspace_root"] == str(tmp_path.resolve())


def test_brotli_can_be_disabled(tmp_path: Path) -> None:
    client = make_client_with_compression(tmp_path, enabled=False)
    response = client.get("/api/system/info", headers={"Accept-Encoding": "br"})

    assert response.status_code == 200
    assert "content-encoding" not in response.headers


def test_brotli_respects_zero_quality(tmp_path: Path) -> None:
    client = make_client_with_compression(tmp_path)
    response = client.get("/api/system/info", headers={"Accept-Encoding": "br;q=0, *;q=1"})

    assert response.status_code == 200
    assert "content-encoding" not in response.headers


def test_brotli_stream_compresses_event_streams(tmp_path: Path) -> None:
    client = make_client_with_compression(tmp_path)
    sample = tmp_path / "sample.xyz"
    sample.write_text("1\nframe 0\nH 0 0 0\n1\nframe 1\nH 0 0 1\n", encoding="utf-8")

    response = client.get(
        "/api/structures/ase/frames.stream",
        params={"path": str(sample), "chunk": 1},
        headers={"Accept-Encoding": "br"},
    )

    assert response.status_code == 200
    assert response.headers["content-type"].startswith("text/event-stream")
    assert response.headers["content-encoding"] == "br"
    assert "content-length" not in response.headers
    assert "accept-encoding" in response.headers["vary"].lower()
    assert "event: chunk" in response.text


def test_plugins_can_be_listed_activated_and_served(tmp_path: Path) -> None:
    client = make_client(tmp_path)
    sample = tmp_path / "sample.log"
    sample.write_text("not a quantum chemistry output\n", encoding="utf-8")

    listing = client.get("/api/plugins")
    assert listing.status_code == 200
    assert any(plugin["id"] == "cclib" for plugin in listing.json()["plugins"])

    dependencies = client.get("/api/plugins/cclib/dependencies")
    assert dependencies.status_code == 200
    assert dependencies.json()["python"]["mode"] == "host"
    assert dependencies.json()["python"]["requirements"].endswith("plugins\\cclib\\backend\\requirements.txt") or dependencies.json()["python"]["requirements"].endswith("plugins/cclib/backend/requirements.txt")

    bad_external = client.post("/api/plugins/cclib/dependencies/external", json={"python": str(tmp_path / "missing-python")})
    assert bad_external.status_code == 404
    assert bad_external.json()["error"]["code"] == "PLUGIN_EXTERNAL_PYTHON_NOT_FOUND"

    activated = client.post("/api/plugins/cclib/activate")
    assert activated.status_code == 200
    assert activated.json()["api_base"] == "/api/plugins/cclib/api"

    asset = client.get("/api/plugins/cclib/assets")
    assert asset.status_code == 200
    assert b"cclib" in asset.content

    probe = client.post("/api/plugins/cclib/api/probe", json={"path": str(sample)})
    assert probe.status_code == 200
    assert probe.json()["handler"] == "cclib-output"


def test_plugin_get_routes_take_precedence_over_spa_fallback(tmp_path: Path) -> None:
    plugins_dir = tmp_path / "plugins"
    plugin_dir = plugins_dir / "dummy-get"
    backend_dir = plugin_dir / "backend"
    backend_dir.mkdir(parents=True)
    (plugin_dir / "chemssh-plugin.json").write_text(
        json.dumps(
            {
                "schema_version": 1,
                "id": "dummy-get",
                "name": "Dummy GET",
                "version": "0.1.0",
                "entry": {
                    "backend": {
                        "type": "python",
                        "module": "backend.plugin",
                        "factory": "create_plugin",
                    }
                },
                "panels": [{"id": "main", "title": "Dummy GET"}],
            }
        ),
        encoding="utf-8",
    )
    (backend_dir / "plugin.py").write_text(
        "\n".join(
            [
                "from fastapi import APIRouter",
                "",
                "class DummyPlugin:",
                "    def __init__(self, context):",
                "        self.router = APIRouter()",
                "        self.router.get('/hello')(self.hello)",
                "",
                "    def hello(self):",
                "        return {'ok': True}",
                "",
                "def create_plugin(context):",
                "    return DummyPlugin(context)",
            ]
        ),
        encoding="utf-8",
    )

    settings = Settings(
        workspace=WorkspaceConfig(root=tmp_path),
        plugins=PluginsConfig(directories=[plugins_dir]),
    )
    client = TestClient(create_app(settings))

    activated = client.post("/api/plugins/dummy-get/activate")
    assert activated.status_code == 200

    response = client.get("/api/plugins/dummy-get/api/hello")
    assert response.status_code == 200
    assert response.headers["content-type"].startswith("application/json")
    assert response.json() == {"ok": True}

    deactivated = client.post("/api/plugins/dummy-get/deactivate")
    assert deactivated.status_code == 200
    assert deactivated.json()["active"] is False

    removed = client.get("/api/plugins/dummy-get/api/hello")
    assert not (
        removed.status_code == 200
        and removed.headers.get("content-type", "").startswith("application/json")
        and removed.json() == {"ok": True}
    )

    reactivated = client.post("/api/plugins/dummy-get/activate")
    assert reactivated.status_code == 200

    restored = client.get("/api/plugins/dummy-get/api/hello")
    assert restored.status_code == 200
    assert restored.headers["content-type"].startswith("application/json")
    assert restored.json() == {"ok": True}

    route_paths = [getattr(route, "path", None) for route in client.app.router.routes]
    if "/{full_path:path}" in route_paths:
        probe_scope = {"type": "http", "path": "/api/plugins/dummy-get/api/hello", "method": "GET"}
        plugin_route_index = next(
            idx
            for idx, route in enumerate(client.app.router.routes)
            if route.matches(probe_scope)[0].name == "FULL"
        )
        assert plugin_route_index < route_paths.index("/{full_path:path}")


def test_files_api_blocks_path_traversal(tmp_path: Path) -> None:
    client = make_client(tmp_path)

    response = client.get("/api/files/list", params={"path": str(tmp_path / "..")})

    assert response.status_code == 403
    assert response.json()["error"]["code"] == "FORBIDDEN_PATH"


def test_bmp_preview_skips_text_tail(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    from PIL import Image
    from backend.app.providers.filesystem.local_fs import LocalFileSystemProvider

    def unexpected_tail(*args, **kwargs):
        pytest.fail("Image data must not be read as log text")

    monkeypatch.setattr(LocalFileSystemProvider, "tail_text_file", unexpected_tail)
    sample = tmp_path / "OUTCAR.BMP"
    Image.new("RGB", (64, 64)).save(sample)
    client = make_client(tmp_path)
    params = {"path": str(sample)}
    blocked = client.get("/api/files/tail", params=params)
    assert blocked.status_code == 415
    assert blocked.json()["error"]["code"] == "IMAGE_NOT_TAILABLE"
    preview = client.get("/api/files/image", params=params)
    assert preview.status_code == 200
    assert preview.headers["content-type"] == "image/bmp"
    assert preview.content == sample.read_bytes()


def test_tail_defaults_and_cap(tmp_path: Path) -> None:
    client = make_client(tmp_path)
    sample = tmp_path / "payload.bin"
    sample.write_text("".join(f"line {i}\n" for i in range(1, 151)), encoding="utf-8")

    default_tail = client.get("/api/files/tail", params={"path": str(sample)})
    assert default_tail.status_code == 200
    assert default_tail.json()["lines"] == 20
    assert default_tail.json()["content"].splitlines() == [f"line {i}" for i in range(131, 151)]

    capped_tail = client.get("/api/files/tail", params={"path": str(sample), "lines": 500})
    assert capped_tail.status_code == 200
    assert capped_tail.json()["lines"] == 100
    assert capped_tail.json()["content"].splitlines() == [f"line {i}" for i in range(51, 151)]


def test_download_archive_contains_selected_paths(tmp_path: Path) -> None:
    client = make_client(tmp_path)
    sample = tmp_path / "sample.txt"
    folder = tmp_path / "folder"
    nested = folder / "nested.txt"
    folder.mkdir()
    sample.write_text("sample\n", encoding="utf-8")
    nested.write_text("nested\n", encoding="utf-8")

    response = client.post(
        "/api/files/download-archive",
        json={"paths": [str(sample), str(folder)]},
    )

    assert response.status_code == 200
    with ZipFile(BytesIO(response.content)) as archive:
        names = set(archive.namelist())
        assert "sample.txt" in names
        assert "folder/" in names
        assert "folder/nested.txt" in names


def test_download_selection_get_archives_multiple_paths(tmp_path: Path) -> None:
    client = make_client(tmp_path)
    sample = tmp_path / "sample.txt"
    folder = tmp_path / "folder"
    nested = folder / "nested.txt"
    folder.mkdir()
    sample.write_text("sample\n", encoding="utf-8")
    nested.write_text("nested\n", encoding="utf-8")

    response = client.get(
        "/api/files/download-selection",
        params=[("path", str(sample)), ("path", str(folder))],
    )

    assert response.status_code == 200
    assert response.headers["content-type"] == "application/zip"
    with ZipFile(BytesIO(response.content)) as archive:
        names = set(archive.namelist())
        assert "sample.txt" in names
        assert "folder/" in names
        assert "folder/nested.txt" in names


def test_download_selection_single_dir_returns_named_zip(tmp_path: Path) -> None:
    client = make_client(tmp_path)
    folder = tmp_path / "traj_test.tmp.ftraj"
    folder.mkdir()
    (folder / "header.bin").write_bytes(b"FTRAJ001")

    response = client.get(
        "/api/files/download-selection",
        params=[("path", str(folder))],
    )

    assert response.status_code == 200
    assert response.headers["content-type"] == "application/zip"
    assert 'filename="traj_test.tmp.ftraj.zip"' in response.headers.get("content-disposition", "")
    with ZipFile(BytesIO(response.content)) as archive:
        names = set(archive.namelist())
        assert names == {"traj_test.tmp.ftraj/", "traj_test.tmp.ftraj/header.bin"}


def test_preview_rejects_zip_disguised_ftraj_file(tmp_path: Path) -> None:
    client = make_client(tmp_path)
    fake_ftraj = tmp_path / "packed.tmp.ftraj"
    fake_ftraj.write_bytes(b"PK\x03\x04fake-zip")

    response = client.get("/api/structures/ase/preview", params={"path": str(fake_ftraj)})

    assert response.status_code == 400
    payload = response.json()
    assert payload["error"]["code"] == "FTRAJ_INVALID"
    assert "ZIP archive" in payload["error"]["message"]


def test_delete_directory_uses_native_rm_recursive(tmp_path: Path, monkeypatch) -> None:
    client = make_client(tmp_path)
    directory = tmp_path / "case"
    nested = directory / "nested"
    nested.mkdir(parents=True)
    (nested / "input.inp").write_text("input\n", encoding="utf-8")
    captured: dict[str, object] = {}

    def fake_which(command: str) -> str | None:
        return "/usr/bin/rm" if command == "rm" else None

    def fake_run(command: list[str], **kwargs) -> subprocess.CompletedProcess[str]:
        captured["command"] = command
        captured["kwargs"] = kwargs
        target = Path(command[-1])
        for child in sorted(target.rglob("*"), reverse=True):
            if child.is_file():
                child.unlink()
            else:
                child.rmdir()
        target.rmdir()
        return subprocess.CompletedProcess(command, 0, stdout="", stderr="")

    monkeypatch.setattr("backend.app.providers.filesystem.local_fs.shutil.which", fake_which)
    monkeypatch.setattr("backend.app.providers.filesystem.local_fs.subprocess.run", fake_run)
    monkeypatch.setattr("backend.app.providers.filesystem.local_fs._is_windows", lambda: False)

    response = client.delete("/api/files/delete", params={"path": str(directory)})

    assert response.status_code == 200
    assert captured["command"] == ["/usr/bin/rm", "-rf", "--", str(directory.resolve())]
    assert captured["kwargs"] == {"capture_output": True, "text": True, "check": False}
    assert not directory.exists()


def test_upload_accepts_relative_path_and_overwrites_nested_file(tmp_path: Path) -> None:
    client = make_client(tmp_path)
    existing = tmp_path / "A" / "B.txt"
    keep = tmp_path / "A" / "C.txt"
    existing.parent.mkdir()
    existing.write_text("old\n", encoding="utf-8")
    keep.write_text("keep\n", encoding="utf-8")

    response = client.post(
        "/api/files/upload",
        data={"path": str(tmp_path), "relative_path": "A/B.txt"},
        files={"file": ("B.txt", b"new\n", "text/plain")},
    )

    assert response.status_code == 200
    assert existing.read_text(encoding="utf-8") == "new\n"
    assert keep.read_text(encoding="utf-8") == "keep\n"


@pytest.mark.skipif(os.name != "posix", reason="POSIX file modes")
def test_new_files_respect_process_umask(tmp_path: Path) -> None:
    client = make_client(tmp_path)
    previous_umask = os.umask(0o027)
    try:
        response = client.post(
            "/api/files/upload",
            data={"path": str(tmp_path)},
            files={"file": ("created.txt", b"new\n", "text/plain")},
        )
        write = client.post(
            "/api/files/write",
            json={"path": str(tmp_path / "edited.txt"), "content": "new\n"},
        )
    finally:
        os.umask(previous_umask)

    assert response.status_code == 200
    assert write.status_code == 200
    assert (tmp_path / "created.txt").stat().st_mode & 0o777 == 0o640
    assert (tmp_path / "edited.txt").stat().st_mode & 0o777 == 0o640


@pytest.mark.parametrize("fmt, tools", [("tar", ("tar",)), ("zip", ("zip",)), ("tar.zst", ("tar", "zstd"))])
def test_compress_publishes_archive_and_cleans_staging(tmp_path: Path, fmt: str, tools: tuple[str, ...], monkeypatch: pytest.MonkeyPatch) -> None:
    if not all(shutil.which(tool) for tool in tools):
        pytest.skip("compression tools unavailable")
    client = make_client(tmp_path)
    source = tmp_path / ("-danger.txt" if fmt == "zip" else "input.txt")
    source.write_bytes(b"sample\n")
    existing = tmp_path / f"{source.name}.{fmt}"
    def link_or_unsupported(src, dst, *, follow_symlinks=True):
        raise OSError(errno.EPERM, "hard links are not supported")

    monkeypatch.setattr(os, "link", link_or_unsupported)
    existing.write_bytes(b"existing")

    response = client.post(
        "/api/files/compress",
        json={"paths": [str(source)], "target_directory": str(tmp_path), "format": fmt},
    )

    assert response.status_code == 200, response.text
    output = tmp_path / f"{source.name}_new.{fmt}"
    assert Path(response.json()["path"]) == output
    assert existing.read_bytes() == b"existing"
    assert not list(tmp_path.glob(".chemssh-pack-*"))
    if fmt == "zip":
        with ZipFile(output) as archive:
            assert archive.read(source.name) == b"sample\n"
    elif fmt == "tar":
        with tarfile.open(output) as archive:
            entry = archive.extractfile(f"./{source.name}")
            assert entry is not None and entry.read() == b"sample\n"
    else:
        assert output.read_bytes().startswith(b"\x28\xb5\x2f\xfd")


@pytest.mark.parametrize(
    "fmt, tools",
    [
        ("tar", ("tar",)),
        ("tar.gz", ("tar", "gzip")),
        ("tar.xz", ("tar", "xz")),
        ("tar.zst", ("tar", "zstd")),
        ("zip", ("zip",)),
    ],
)
def test_archive_api_round_trips_directories(tmp_path: Path, fmt: str, tools: tuple[str, ...]) -> None:
    if not all(shutil.which(tool) for tool in tools):
        pytest.skip("compression tools unavailable")
    client = make_client(tmp_path)
    source = tmp_path / "contents"
    (source / "empty").mkdir(parents=True)
    (source / "sample.txt").write_bytes(b"sample\n")
    destination = tmp_path / "restored"
    destination.mkdir()

    packed = client.post(
        "/api/files/compress",
        json={"paths": [str(source)], "target_directory": str(tmp_path), "format": fmt},
    )
    assert packed.status_code == 200, packed.text
    unpacked = client.post(
        "/api/files/extract",
        json={"path": packed.json()["path"], "target_directory": str(destination)},
    )

    assert unpacked.status_code == 200, unpacked.text
    assert list(destination.iterdir()) == [destination / source.name]
    assert (destination / source.name / "sample.txt").read_bytes() == b"sample\n"
    assert (destination / source.name / "empty").is_dir()


def test_compress_reports_unsupported_atomic_publication(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    from backend.app.services import file_service

    if shutil.which("tar") is None:
        pytest.skip("tar unavailable")
    source = tmp_path / "sample.txt"
    source.write_bytes(b"sample")

    def unsupported_link(*args, **kwargs):
        raise OSError(errno.ENOTSUP, "hard links unavailable")

    def unsupported_rename(*args, **kwargs):
        raise OSError(errno.EINVAL, "exclusive rename unavailable")

    monkeypatch.setattr(file_service.os, "link", unsupported_link)
    monkeypatch.setattr(file_service, "rename_exact", unsupported_rename)
    response = make_client(tmp_path).post(
        "/api/files/compress",
        json={"paths": [str(source)], "target_directory": str(tmp_path), "format": "tar"},
    )
    assert response.status_code == 500
    assert response.json()["error"]["code"] == "ARCHIVE_PUBLISH_UNSUPPORTED"
    assert list(tmp_path.iterdir()) == [source]


def test_extract_tar_skips_root_directory_entry(tmp_path: Path) -> None:
    tar = shutil.which("tar")
    if tar is None:
        pytest.skip("tar unavailable")
    source = tmp_path / "source"
    (source / "sub").mkdir(parents=True)
    (source / "sub" / "sample.txt").write_bytes(b"sample\n")
    archive_path = tmp_path / "root.tar"
    subprocess.run([tar, "-cf", str(archive_path), "-C", str(source), "."], check=True)
    with tarfile.open(archive_path) as archive:
        root = archive.next()
        assert root is not None and root.isdir() and root.name in {".", "./"}

    destination = tmp_path / "restored"
    destination.mkdir()
    response = make_client(tmp_path).post(
        "/api/files/extract",
        json={"path": str(archive_path), "target_directory": str(destination)},
    )

    assert response.status_code == 200, response.text
    assert list(destination.iterdir()) == [destination / "sub"]
    assert (destination / "sub" / "sample.txt").read_bytes() == b"sample\n"


def test_extract_publish_reports_incomplete_rollback(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    from backend.app.services import file_service

    source = tmp_path / "stage"
    destination = tmp_path / "destination"
    source.mkdir()
    destination.mkdir()
    (source / "a.txt").write_text("a", encoding="utf-8")
    (source / "b.txt").write_text("b", encoding="utf-8")
    service = file_service.FileService(Settings(workspace=WorkspaceConfig(root=tmp_path)))
    real_rename = file_service.rename_exact
    calls = 0

    def fail_publish_and_rollback(src: Path, dst: Path) -> None:
        nonlocal calls
        calls += 1
        if calls == 1:
            real_rename(src, dst)
        else:
            raise OSError(errno.EIO, "injected rename failure")

    monkeypatch.setattr(file_service, "rename_exact", fail_publish_and_rollback)
    with pytest.raises(file_service.AppError) as raised:
        service._publish_staged_tree(source, destination)

    assert raised.value.code == "ARCHIVE_ROLLBACK_FAILED"
    assert "a.txt" in raised.value.message
    assert (destination / "a.txt").read_text(encoding="utf-8") == "a"
    assert (source / "b.txt").read_text(encoding="utf-8") == "b"


def test_move_paths_does_not_follow_target_directory_symlink(tmp_path: Path) -> None:
    client = make_client(tmp_path)
    source = tmp_path / "source.txt"
    target = tmp_path / "target"
    outside = tmp_path / "outside"
    target.mkdir()
    outside.mkdir()
    source.write_text("source\n", encoding="utf-8")
    (outside / "source.txt").write_text("existing\n", encoding="utf-8")
    (target / "source.txt").symlink_to(outside, target_is_directory=True)

    response = client.post(
        "/api/files/move",
        json={"paths": [str(source)], "target_directory": str(target)},
    )

    assert response.status_code == 409
    assert response.json()["error"]["code"] == "PATH_EXISTS"
    assert source.exists()
    assert (outside / "source.txt").read_text(encoding="utf-8") == "existing\n"


def test_upload_relative_path_blocks_traversal(tmp_path: Path) -> None:
    client = make_client(tmp_path)

    response = client.post(
        "/api/files/upload",
        data={"path": str(tmp_path), "relative_path": "../escape.txt"},
        files={"file": ("escape.txt", b"bad", "text/plain")},
    )

    assert response.status_code == 400
    assert response.json()["error"]["code"] == "INVALID_NAME"


def test_move_paths_moves_exact_entries_and_refreshes_target(tmp_path: Path) -> None:
    client = make_client(tmp_path)
    source_file = tmp_path / "sample.txt"
    source_dir = tmp_path / "case"
    nested = source_dir / "input.inp"
    target = tmp_path / "target"
    source_file.write_text("sample\n", encoding="utf-8")
    source_dir.mkdir()
    nested.write_text("input\n", encoding="utf-8")
    target.mkdir()
    response = client.post(
        "/api/files/move",
        json={"paths": [str(source_file), str(source_dir)], "target_directory": str(target)},
    )

    assert response.status_code == 200
    assert response.json()["path"] == str(target.resolve())
    assert not source_file.exists()
    assert (target / "sample.txt").read_text(encoding="utf-8") == "sample\n"
    assert (target / "case" / "input.inp").read_text(encoding="utf-8") == "input\n"


def test_move_paths_blocks_self_descendant_and_existing_targets(tmp_path: Path) -> None:
    client = make_client(tmp_path)
    source_dir = tmp_path / "case"
    nested_target = source_dir / "nested"
    sibling = tmp_path / "sibling"
    source_file = tmp_path / "sample.txt"
    source_dir.mkdir()
    nested_target.mkdir()
    sibling.mkdir()
    source_file.write_text("sample\n", encoding="utf-8")
    (sibling / "sample.txt").write_text("existing\n", encoding="utf-8")

    into_self = client.post(
        "/api/files/move",
        json={"paths": [str(source_dir)], "target_directory": str(nested_target)},
    )
    collision = client.post(
        "/api/files/move",
        json={"paths": [str(source_file)], "target_directory": str(sibling)},
    )

    assert into_self.status_code == 400
    assert into_self.json()["error"]["code"] == "MOVE_INTO_SELF"
    assert collision.status_code == 409
    assert collision.json()["error"]["code"] == "PATH_EXISTS"


def test_move_paths_can_overwrite_merge_and_suffix_conflicts(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.setattr("backend.app.providers.filesystem.local_fs.shutil.which", lambda command: None)
    client = make_client(tmp_path)
    source = tmp_path / "source"
    target = tmp_path / "target"
    source.mkdir()
    target.mkdir()

    source_file = source / "sample.txt"
    target_file = target / "sample.txt"
    source_file.write_text("new sample\n", encoding="utf-8")
    target_file.write_text("old sample\n", encoding="utf-8")

    source_dir = source / "case"
    target_dir = target / "case"
    source_dir.mkdir()
    target_dir.mkdir()
    (source_dir / "input.inp").write_text("new input\n", encoding="utf-8")
    (target_dir / "input.inp").write_text("old input\n", encoding="utf-8")
    (target_dir / "keep.out").write_text("keep\n", encoding="utf-8")

    suffix_source = source / "beta.txt"
    suffix_source.write_text("beta\n", encoding="utf-8")
    (target / "beta.txt").write_text("existing beta\n", encoding="utf-8")

    response = client.post(
        "/api/files/move",
        json={
            "target_directory": str(target),
            "items": [
                {"path": str(source_file), "overwrite": True},
                {"path": str(source_dir), "overwrite": True},
                {"path": str(suffix_source), "target_name": "beta.txt.new"},
            ],
        },
    )

    assert response.status_code == 200
    assert not source_file.exists()
    assert not source_dir.exists()
    assert not suffix_source.exists()
    assert target_file.read_text(encoding="utf-8") == "new sample\n"
    assert (target_dir / "input.inp").read_text(encoding="utf-8") == "new input\n"
    assert (target_dir / "keep.out").read_text(encoding="utf-8") == "keep\n"
    assert (target / "beta.txt").read_text(encoding="utf-8") == "existing beta\n"
    assert (target / "beta.txt.new").read_text(encoding="utf-8") == "beta\n"


def test_move_paths_rolls_back_after_late_failure(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    from backend.app.providers.filesystem import local_fs

    source = tmp_path / "source"
    target = tmp_path / "target"
    (source / "case").mkdir(parents=True)
    (target / "case").mkdir(parents=True)
    (source / "case" / "input.txt").write_bytes(b"new")
    (target / "case" / "input.txt").write_bytes(b"old")
    late = source / "late.txt"
    late.write_bytes(b"late")
    real_rename = local_fs.rename_exact

    def fail_last(source: Path, destination: Path, *, overwrite: bool = False) -> None:
        if source == late:
            raise OSError(errno.EIO, "simulated move failure")
        real_rename(source, destination, overwrite=overwrite)

    monkeypatch.setattr(local_fs, "rename_exact", fail_last)
    response = make_client(tmp_path).post(
        "/api/files/move",
        json={"target_directory": str(target), "items": [
            {"path": str(source / "case"), "overwrite": True},
            {"path": str(late)},
        ]},
    )
    assert response.status_code == 500
    assert response.json()["error"]["code"] == "MOVE_FAILED"
    assert (source / "case" / "input.txt").read_bytes() == b"new"
    assert (target / "case" / "input.txt").read_bytes() == b"old"
    assert late.read_bytes() == b"late"
    assert not list(target.glob(".chemssh-move-*"))


def test_move_paths_preserves_backup_when_rollback_fails(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from backend.app.providers.filesystem import local_fs

    source = tmp_path / "source"
    target = tmp_path / "target"
    source.mkdir()
    target.mkdir()
    original = target / "item.txt"
    original.write_bytes(b"original")
    replacement = source / "item.txt"
    replacement.write_bytes(b"replacement")
    later = source / "later.txt"
    later.write_bytes(b"later")
    real_rename = local_fs.rename_exact

    def fail_move_and_rollback(src: Path, dst: Path, *, overwrite: bool = False) -> None:
        if src == later or (src == target / "item.txt" and dst == source / "item.txt"):
            raise OSError(errno.EIO, "simulated move/rollback failure")
        real_rename(src, dst, overwrite=overwrite)

    monkeypatch.setattr(local_fs, "rename_exact", fail_move_and_rollback)
    response = make_client(tmp_path).post(
        "/api/files/move",
        json={"target_directory": str(target), "items": [
            {"path": str(replacement), "overwrite": True}, {"path": str(later)}
        ]},
    )

    assert response.status_code == 500
    assert response.json()["error"]["code"] == "MOVE_ROLLBACK_FAILED"
    backup_dirs = list(target.glob(".chemssh-move-*"))
    assert len(backup_dirs) == 1
    saved_originals = [path for path in backup_dirs[0].iterdir() if path.is_file()]
    assert len(saved_originals) == 1 and saved_originals[0].read_bytes() == b"original"


def test_move_items_without_conflict_moves_exact_entries(tmp_path: Path) -> None:
    client = make_client(tmp_path)
    source = tmp_path / "source"
    target = tmp_path / "target"
    mixed = source / "mixed"
    nested = mixed / "nested"
    nested.mkdir(parents=True)
    target.mkdir()
    (mixed / "file.txt").write_text("file\n", encoding="utf-8")
    (nested / "child.txt").write_text("child\n", encoding="utf-8")
    response = client.post(
        "/api/files/move",
        json={
            "target_directory": str(target),
            "items": [{"path": str(mixed), "overwrite": True}],
        },
    )

    assert response.status_code == 200
    assert (target / "mixed" / "file.txt").read_text(encoding="utf-8") == "file\n"
    assert (target / "mixed" / "nested" / "child.txt").read_text(encoding="utf-8") == "child\n"


def test_copy_paths_can_overwrite_merge_and_suffix_conflicts(tmp_path: Path) -> None:
    client = make_client(tmp_path)
    source = tmp_path / "source"
    target = tmp_path / "target"
    source.mkdir()
    target.mkdir()

    source_file = source / "sample.txt"
    target_file = target / "sample.txt"
    source_file.write_text("new sample\n", encoding="utf-8")
    target_file.write_text("old sample\n", encoding="utf-8")

    source_dir = source / "case"
    target_dir = target / "case"
    source_dir.mkdir()
    target_dir.mkdir()
    (source_dir / "input.inp").write_text("new input\n", encoding="utf-8")
    (target_dir / "input.inp").write_text("old input\n", encoding="utf-8")
    (target_dir / "keep.out").write_text("keep\n", encoding="utf-8")

    suffix_source = source / "beta.txt"
    suffix_source.write_text("beta\n", encoding="utf-8")
    (target / "beta.txt").write_text("existing beta\n", encoding="utf-8")

    response = client.post(
        "/api/files/copy",
        json={
            "target_directory": str(target),
            "items": [
                {"path": str(source_file), "overwrite": True},
                {"path": str(source_dir), "overwrite": True},
                {"path": str(suffix_source), "target_name": "beta.txt.new"},
            ],
        },
    )

    assert response.status_code == 200
    assert source_file.read_text(encoding="utf-8") == "new sample\n"
    assert (source_dir / "input.inp").read_text(encoding="utf-8") == "new input\n"
    assert suffix_source.read_text(encoding="utf-8") == "beta\n"
    assert target_file.read_text(encoding="utf-8") == "new sample\n"
    assert (target_dir / "input.inp").read_text(encoding="utf-8") == "new input\n"
    assert (target_dir / "keep.out").read_text(encoding="utf-8") == "keep\n"
    assert (target / "beta.txt").read_text(encoding="utf-8") == "existing beta\n"
    assert (target / "beta.txt.new").read_text(encoding="utf-8") == "beta\n"


def test_copy_paths_in_same_directory_with_new_suffix(tmp_path: Path) -> None:
    client = make_client(tmp_path)
    source_file = tmp_path / "vasp.script"
    source_file.write_text("#!/bin/sh\n", encoding="utf-8")
    existing_copy = tmp_path / "vasp.script.new"
    existing_copy.write_text("existing copy\n", encoding="utf-8")
    source_dir = tmp_path / "case"
    source_dir.mkdir()
    (source_dir / "input.inp").write_text("input\n", encoding="utf-8")

    response = client.post(
        "/api/files/copy",
        json={
            "paths": [str(source_file), str(source_dir)],
            "target_directory": str(tmp_path),
            "items": [
                {"path": str(source_file), "target_name": "vasp.script.new.new", "overwrite": False},
                {"path": str(source_dir), "target_name": "case.new", "overwrite": False},
            ],
        },
    )

    assert response.status_code == 200
    assert source_file.read_text(encoding="utf-8") == "#!/bin/sh\n"
    assert existing_copy.read_text(encoding="utf-8") == "existing copy\n"
    assert (tmp_path / "vasp.script.new.new").read_text(encoding="utf-8") == "#!/bin/sh\n"
    assert (source_dir / "input.inp").read_text(encoding="utf-8") == "input\n"
    assert (tmp_path / "case.new" / "input.inp").read_text(encoding="utf-8") == "input\n"


def test_copy_paths_rejects_overwriting_same_path(tmp_path: Path) -> None:
    client = make_client(tmp_path)
    source = tmp_path / "sample.txt"
    source.write_text("sample\n", encoding="utf-8")

    response = client.post(
        "/api/files/copy",
        json={
            "target_directory": str(tmp_path),
            "items": [{"path": str(source), "overwrite": True}],
        },
    )

    assert response.status_code == 400
    assert response.json()["error"]["code"] == "COPY_SAME_PATH"
    assert source.read_text(encoding="utf-8") == "sample\n"


def test_copy_paths_blocks_self_descendant_and_existing_targets(tmp_path: Path) -> None:
    client = make_client(tmp_path)
    source_dir = tmp_path / "case"
    nested_target = source_dir / "nested"
    sibling = tmp_path / "sibling"
    source_file = tmp_path / "sample.txt"
    source_dir.mkdir()
    nested_target.mkdir()
    sibling.mkdir()
    source_file.write_text("sample\n", encoding="utf-8")
    (sibling / "sample.txt").write_text("existing\n", encoding="utf-8")

    into_self = client.post(
        "/api/files/copy",
        json={"paths": [str(source_dir)], "target_directory": str(nested_target)},
    )
    collision = client.post(
        "/api/files/copy",
        json={"paths": [str(source_file)], "target_directory": str(sibling)},
    )

    assert into_self.status_code == 400
    assert into_self.json()["error"]["code"] == "COPY_INTO_SELF"
    assert collision.status_code == 409
    assert collision.json()["error"]["code"] == "PATH_EXISTS"


def test_submit_job_uses_requested_queue_command(tmp_path: Path, monkeypatch) -> None:
    client = make_client(tmp_path)
    script = tmp_path / "vasp.script"
    script.write_text("#!/bin/sh\n", encoding="utf-8")
    captured: dict[str, object] = {}

    def fake_which(command: str) -> str:
        return f"/usr/bin/{command}"

    def fake_run(command: list[str], **kwargs) -> subprocess.CompletedProcess[str]:
        captured["command"] = command
        captured["cwd"] = kwargs.get("cwd")
        return subprocess.CompletedProcess(command, 0, stdout="12345.server\n", stderr="")

    monkeypatch.setattr(slurm_provider.shutil, "which", fake_which)
    monkeypatch.setattr(slurm_provider.subprocess, "run", fake_run)

    response = client.post(
        "/api/jobs/submit",
        json={"workdir": str(tmp_path), "script": "vasp.script", "command": "qsub"},
    )

    assert response.status_code == 200
    assert captured["command"] == ["qsub", "vasp.script"]
    assert captured["cwd"] == str(tmp_path.resolve())
    assert response.json()["scheduler"] == "qsub"
    assert response.json()["job_id"] == "12345.server"


def test_slurm_queue_can_list_all_or_current_user(tmp_path: Path, monkeypatch) -> None:
    client = make_client(tmp_path)
    captured: list[list[str]] = []

    def fake_which(command: str) -> str:
        return f"/usr/bin/{command}"

    def fake_getuser() -> str:
        return "alice"

    def fake_run(command: list[str], **kwargs) -> subprocess.CompletedProcess[str]:
        captured.append(command)
        payload = {
            "jobs": [
                {
                    "job_id": 101,
                    "name": "job",
                    "user_name": "bob",
                    "job_state": "RUNNING",
                    "partition": "debug",
                    "time": {"elapsed": 12},
                    "working_directory": str(tmp_path),
                }
            ]
        }
        return subprocess.CompletedProcess(command, 0, stdout=json.dumps(payload), stderr="")

    monkeypatch.setattr(slurm_provider.shutil, "which", fake_which)
    monkeypatch.setattr(slurm_provider.getpass, "getuser", fake_getuser)
    monkeypatch.setattr(slurm_provider.subprocess, "run", fake_run)

    all_jobs = client.get("/api/queue/list")
    current_user_jobs = client.get("/api/queue/list", params={"current_user_only": True})

    assert all_jobs.status_code == 200
    assert current_user_jobs.status_code == 200
    assert captured == [["squeue", "--json"], ["squeue", "-u", "alice", "--json"]]


def test_pbs_queue_actions_use_pbs_commands(tmp_path: Path, monkeypatch) -> None:
    client = make_client(tmp_path, scheduler="pbs")
    captured: list[list[str]] = []

    def fake_which(command: str) -> str:
        return f"/usr/bin/{command}"

    def fake_run(command: list[str], **kwargs) -> subprocess.CompletedProcess[str]:
        captured.append(command)
        return subprocess.CompletedProcess(command, 0, stdout="", stderr="")

    monkeypatch.setattr(pbs_provider.shutil, "which", fake_which)
    monkeypatch.setattr(pbs_provider.subprocess, "run", fake_run)

    hold = client.post("/api/queue/action", json={"job_id": "123.server", "action": "hold"})
    release = client.post("/api/queue/action", json={"job_id": "123.server", "action": "release"})
    cancel = client.post("/api/queue/action", json={"job_id": "123.server", "action": "cancel"})

    assert hold.status_code == 200
    assert release.status_code == 200
    assert cancel.status_code == 200
    assert captured == [["qhold", "123.server"], ["qrls", "123.server"], ["qdel", "123.server"]]
