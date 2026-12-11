from __future__ import annotations

import base64
import importlib
import json
import sqlite3
import struct
import sys
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from pathlib import Path
from threading import Barrier

import numpy as np
import pytest
from ase import Atoms
from ase.calculators.singlepoint import SinglePointCalculator
from ase.constraints import FixAtoms, Hookean
from ase.db import connect
from ase.io import write
from ase.io.trajectory import Trajectory
from fastapi.testclient import TestClient

from backend.app.core.config import Settings
from backend.app.main import create_app
from backend.app.services import structure_service


ASE_API = "/api/structures/ase"


@pytest.fixture
def client(tmp_path: Path):
    settings = Settings(
        workspace={"root": tmp_path},
        viewer={"ase": {"max_atoms": 100}},
        client_cache={"enabled": False},
    )
    with TestClient(create_app(settings)) as test_client:
        yield test_client


def _get(client: TestClient, endpoint: str, path: Path, **params):
    response = client.get(f"{ASE_API}/{endpoint}", params={"path": str(path), **params})
    assert response.status_code == 200, response.text
    return response


def _binary(payload: bytes) -> tuple[dict, memoryview]:
    assert payload[:4] == b"CWB1"
    header_size, = struct.unpack_from("<I", payload, 4)
    header_end = 8 + header_size
    return json.loads(payload[8:header_end]), memoryview(payload)[(header_end + 3) // 4 * 4:]


def _array(header: dict, body: memoryview, name: str, dtype: str) -> np.ndarray:
    spec = header["arrays"][name]
    start = spec["offset"]
    return np.frombuffer(body[start:start + spec["byte_length"]], dtype=dtype).reshape(spec["shape"])


def _atoms(index: int, *, symbols: str = "HO", constraint=None) -> Atoms:
    atoms = Atoms(symbols, cell=[10, 11, 12], pbc=[True, False, True])
    atoms.positions[:, 0] = index + np.arange(len(atoms))
    atoms.set_tags(4 + np.arange(len(atoms)))
    atoms.set_constraint(constraint)
    forces = np.zeros((len(atoms), 3))
    forces[0, :2] = [3 * (index + 1), 4 * (index + 1)]
    if len(atoms) > 1:
        forces[1, 2] = 1000
    atoms.calc = SinglePointCalculator(atoms, energy=-float(index + 1), forces=forces)
    return atoms


def _assert_series(series: dict, values: list[float]) -> None:
    assert series["indices"] == list(range(len(values)))
    assert series["values"] == pytest.approx(values)
    assert series["min_frame"] == int(np.argmin(values))
    assert series["min_value"] == pytest.approx(min(values))
    assert series["max_frame"] == int(np.argmax(values))
    assert series["max_value"] == pytest.approx(max(values))


def test_fixed_traj_reads_directly_without_constructing_atoms(client, tmp_path, monkeypatch):
    path = tmp_path / "fixed.traj"
    write(path, [_atoms(i, constraint=FixAtoms(indices=[1])) for i in range(4)])

    def no_atoms(*args, **kwargs):
        raise AssertionError("Fixed .traj with FixAtoms should not construct ASE Atoms on read")

    def no_atom_level_normalization(*args, **kwargs):
        raise AssertionError("Fixed .traj should pack binary arrays directly")

    monkeypatch.setattr(Atoms, "__init__", no_atoms)
    monkeypatch.setattr(structure_service, "_normalize_frame_data_atom_level", no_atom_level_normalization)
    preview = _get(client, "preview", path).json()
    assert preview["topology_stable"] is True
    assert preview["has_global_metrics"] is False
    assert preview["n_frames"] == 4
    assert preview["frame"]["energy"] == -4
    assert preview["frame"]["fmax"] == 20

    frame = _get(client, "frame", path, index=1).json()
    assert frame["positions"] == [[1, 0, 0], [2, 0, 0]]
    assert frame["fixed_indices"] == [1]

    header, body = _binary(_get(client, "frames.bin", path, start=1, count=2).content)
    assert (header["start"], header["count"], header["n_frames_total"]) == (1, 2, 4)
    assert header["topology_stable"] is True
    assert header["symbols"] == ["H", "O"]
    assert header["pbc"] == [True, False, True]
    np.testing.assert_array_equal(_array(header, body, "positions", "<f4")[:, :, 0], [[1, 2], [2, 3]])
    np.testing.assert_array_equal(_array(header, body, "cells", "<f4"), [np.diag([10, 11, 12])] * 2)
    np.testing.assert_array_equal(_array(header, body, "tags", "<i4"), [[4, 5], [4, 5]])
    np.testing.assert_array_equal(_array(header, body, "fixed_mask", "u1"), [[0, 1], [0, 1]])
    np.testing.assert_array_equal(_array(header, body, "energy", "<f4"), [-2, -3])
    np.testing.assert_array_equal(_array(header, body, "fmax", "<f4"), [10, 15])

    metrics = _get(client, "metrics", path).json()
    assert metrics["n_frames"] == 4
    assert metrics["available"] is False and metrics["sampled"] is False
    assert metrics["energy"] is None and metrics["fmax"] is None


def test_traj_hookean_constraint_corrects_energy(client, tmp_path):
    path = tmp_path / "hookean.traj"
    frames = [_atoms(i, constraint=Hookean(a1=0, a2=1, rt=0.5, k=8)) for i in range(2)]
    # At distance 1, the spring adds 0.5 * 8 * (1 - 0.5)**2 = 1 eV.
    write(path, frames)
    frame = _get(client, "frame", path, index=0).json()
    assert frame["energy"] == pytest.approx(0.0)
    header, body = _binary(_get(client, "frames.bin", path, start=0, count=2).content)
    np.testing.assert_allclose(_array(header, body, "energy", "<f4"), [0, -1])


def test_traj_changing_composition_uses_variable_binary_encoding(client, tmp_path):
    path = tmp_path / "mixed.traj"
    # Same atom count in all frames and same species at the endpoints: a check
    # based solely on the count or first/last frame will miss the change.
    write(path, [_atoms(i, symbols=s) for i, s in enumerate(("HO", "HeH", "HO"))])
    header, body = _binary(_get(client, "frames.bin", path, start=0, count=3).content)
    assert header["frame_encoding"] == "variable-atoms-v1"
    assert header["topology_stable"] is False
    np.testing.assert_array_equal(_array(header, body, "frame_atom_counts", "<i4"), [2, 2, 2])
    np.testing.assert_array_equal(_array(header, body, "numbers", "<i4"), [1, 8, 2, 1, 1, 8])


def test_sqlite_metrics_and_variable_frames_follow_surviving_row_order(client, tmp_path):
    path = tmp_path / "deleted.db"
    with connect(path) as database:
        deleted_first = database.write(_atoms(8))
        first = database.write(_atoms(0, constraint=FixAtoms(indices=[1])))
        deleted_middle = database.write(_atoms(9))
        last = database.write(_atoms(2, symbols="He"))
        database.delete([deleted_first, deleted_middle])
        assert [row.id for row in database.select()] == [first, last] == [2, 4]

    # Global metrics use the stored scalar, while frame fmax is calculated
    # from the force array with FixAtoms excluded.
    with closing(sqlite3.connect(path)) as connection, connection:
        connection.execute("UPDATE systems SET fmax = ? WHERE id = ?", (9.0, first))

    preview = _get(client, "preview", path).json()
    assert preview["n_frames"] == 2
    assert preview["has_global_metrics"] is True
    assert preview["topology_stable"] is False
    assert preview["frame"]["symbols"] == ["He"]

    frame = _get(client, "frame", path, index=0).json()
    assert frame["symbols"] == ["H", "O"]
    assert frame["fixed_indices"] == [1]
    assert frame["fmax"] == 5
    header, body = _binary(_get(client, "frames.bin", path, start=0, count=2).content)
    assert header["frame_encoding"] == "variable-atoms-v1"
    np.testing.assert_array_equal(_array(header, body, "numbers", "<i4"), [1, 8, 2])
    np.testing.assert_array_equal(_array(header, body, "fixed_mask", "u1"), [0, 1, 0])

    metrics = _get(client, "metrics", path).json()
    assert metrics["path"] == str(path.resolve())
    assert metrics["n_frames"] == 2
    assert metrics["available"] is True and metrics["sampled"] is False
    _assert_series(metrics["energy"], [-1, -3])
    _assert_series(metrics["fmax"], [9, 15])


def test_json_backed_db_keeps_frame_access_but_has_no_global_metrics(client, tmp_path):
    path = tmp_path / "json-backed.db"
    database = connect(path, type="json")
    first = database.write(_atoms(0))
    deleted = database.write(_atoms(1))
    last = database.write(_atoms(2))
    database.delete([deleted])
    assert [row.id for row in database.select()] == [first, last]

    assert _get(client, "preview", path).json()["n_frames"] == 2
    assert _get(client, "frame", path, index=1).json()["energy"] == -3
    metrics = _get(client, "metrics", path).json()
    assert metrics["n_frames"] == 2
    assert metrics["available"] is False


def test_metric_sampling_retains_extrema_and_finite_endpoints():
    from backend.app.services.structure_readers import downsample_metric_series

    assert downsample_metric_series([None, np.nan, np.inf], 16) == (None, False)
    sparse, sampled = downsample_metric_series([None, 1.0, np.nan, 2.0], 2)
    assert not sampled and sparse.indices == [1, 3]

    values = np.arange(80, dtype=float)
    values[[0, -1]] = np.nan
    values[39], values[55] = -1000.0, 1000.0
    series, sampled = downsample_metric_series(values, 16)
    assert sampled
    assert series.indices == sorted(set(series.indices))
    assert {1, 39, 55, 78}.issubset(series.indices)
    assert series.values == values[series.indices].tolist()
    assert (series.min_frame, series.min_value) == (39, -1000.0)
    assert (series.max_frame, series.max_value) == (55, 1000.0)


def test_outcar_metrics_use_indexed_ionic_steps(client, tmp_path):
    path = tmp_path / "OUTCAR"
    blocks = []
    for step, energy, force_y in [(1, -1.25, 0), (2, -2.50, 4), (3, -1.75, 12)]:
        blocks.append(
            f" ----------------------------------------- Iteration    {step}(   1)  ---------------------------------------\n"
            "      direct lattice vectors                 reciprocal lattice vectors\n"
            "     2.000000 0.000000 0.000000\n"
            "     0.000000 2.000000 0.000000\n"
            "     0.000000 0.000000 2.000000\n"
            " POSITION                                       TOTAL-FORCE (eV/Angst)\n"
            " -----------------------------------------------------------------------------------\n"
            "     0.000000 0.000000 0.000000    3.000000 0.000000 0.000000\n"
            f"     1.000000 0.000000 0.000000    0.000000 {force_y:.6f} 0.000000\n"
            " FREE ENERGIE OF THE ION-ELECTRON SYSTEM (eV)\n"
            " ---------------------------------------------------\n"
            f" free  energy   TOTEN  =       {energy:.6f} eV\n\n"
            f" energy  without entropy=       {energy:.6f}  energy(sigma->0) =       {energy:.6f}\n"
        )
    path.write_text(
        " POTCAR:   PAW_PBE H 15Jun2001\n POTCAR:   PAW_PBE O 08Apr2002\n" * 2
        + " NIONS =      2 ions\n ions per type = 1 1\n"
        + "".join(blocks),
        encoding="utf-8",
    )
    assert _get(client, "preview", path).json()["has_global_metrics"] is True
    metrics = _get(client, "metrics", path, format="vasp-out").json()
    assert metrics["format"] == "vasp-out"
    assert metrics["n_frames"] == 3
    assert metrics["available"] is True and metrics["sampled"] is False
    _assert_series(metrics["energy"], [-1.25, -2.50, -1.75])
    _assert_series(metrics["fmax"], [3, 4, 12])


def test_plain_xyz_metrics_unavailable(client, tmp_path):
    path = tmp_path / "plain.xyz"
    path.write_text("1\nfirst\nH 0 0 0\n1\nsecond\nH 1 0 0\n", encoding="utf-8")
    assert _get(client, "preview", path).json()["has_global_metrics"] is False
    metrics = _get(client, "metrics", path).json()
    assert metrics["path"] == str(path.resolve())
    assert metrics["n_frames"] == 2
    assert metrics["available"] is False and metrics["sampled"] is False
    assert metrics["energy"] is None and metrics["fmax"] is None
    for points in (15, 4097):
        response = client.get(f"{ASE_API}/metrics", params={"path": str(path), "points": points})
        assert response.status_code == 422


@pytest.mark.parametrize("kind", ["traj", "db"])
def test_reader_pool_reuses_invalidates_and_serializes_concurrent_reads(tmp_path, kind):
    from backend.app.services.structure_readers import StructureReaderPool

    path = tmp_path / f"pooled.{kind}"

    def store(indices, *, append=False):
        if kind == "traj":
            with Trajectory(path, mode="a" if append else "w") as trajectory:
                for i in indices:
                    trajectory.write(_atoms(i))
        else:
            with connect(path) as database:
                for i in indices:
                    database.write(_atoms(i))

    store(range(8))
    pool = StructureReaderPool()
    acquire = getattr(pool, f"acquire_{kind}")
    try:
        with acquire(path) as first:
            assert first is not None
            assert first.read_frame_data(0).positions[0, 0] == 0
        with acquire(path) as reused:
            assert reused is first

        store([8], append=True)
        with acquire(path) as updated:
            assert updated is not None and updated is not first
            assert updated.read_frame_data(8).positions[0, 0] == 8

        barrier = Barrier(4)

        def read_worker(worker):
            barrier.wait(timeout=10)
            for offset in range(18):
                index = (2 * offset + worker) % 9
                with acquire(path) as reader:
                    assert reader is updated
                    frame = reader.read_frame_data(index)
                    assert frame.positions[0, 0] == index
                    assert frame.energy == -(index + 1)

        with ThreadPoolExecutor(max_workers=4) as executor:
            list(executor.map(read_worker, range(4)))
    finally:
        pool.close_all()


def test_flashtraj_missing_dependency_returns_501(client, tmp_path, monkeypatch):
    monkeypatch.setitem(sys.modules, "flashtraj", None)
    path = tmp_path / "missing.ftraj"
    path.mkdir()
    (path / "header.bin").write_bytes(b"FTRAJ001")
    (path / "chunks.idx").touch()
    response = client.get(f"{ASE_API}/preview", params={"path": str(path)})
    assert response.status_code == 501, response.text
    assert response.json()["error"]["code"] == "FLASHTRAJ_UNAVAILABLE"


def test_real_flashtraj_directory_endpoints_and_append_refresh(client, tmp_path):
    try:
        flashtraj = importlib.import_module("flashtraj")
    except ModuleNotFoundError as exc:
        if exc.name == "flashtraj":
            pytest.skip("optional FlashTraj package is not installed")
        raise

    path = tmp_path / "movie.ftraj"
    n_frames = 41
    energies = [float(-i) for i in range(n_frames)]
    fmaxes = [float(i + 1) for i in range(n_frames)]
    energies[11], energies[17] = -1000.0, 1000.0
    fmaxes[7], fmaxes[23] = 0.0, 123.0

    def push(writer, i, energy, fmax):
        x = i / 10
        writer.push([[x, 0, 0], [x + 0.75, 0, 0]], np.diag([10., 10., 10.]), energy, fmax=fmax)

    with flashtraj.Writer(path, atomic_numbers=[1, 1], pbc=[True, True, True],
                          chunk_frames=8, store_forces=False, store_fmax=True) as writer:
        for i, (energy, fmax) in enumerate(zip(energies, fmaxes)):
            push(writer, i, energy, fmax)

    listing = client.get("/api/files/list", params={"path": str(tmp_path)})
    assert listing.status_code == 200, listing.text
    item, = [entry for entry in listing.json()["items"] if entry["name"] == path.name]
    assert item["preview_type"] == "structure"
    assert item["format"] == "flashtraj"
    assert item["type"] == "directory"
    assert item["extension"] == ".ftraj"
    assert item["size"] > 0

    preview = _get(client, "preview", path).json()
    assert preview["format"] == "flashtraj"
    assert preview["preferred_chunk_frames"] == 8
    assert preview["n_frames"] == n_frames
    assert preview["has_global_metrics"] is True
    assert preview["topology_stable"] is True

    frame = _get(client, "frame", path, index=11).json()
    assert frame["symbols"] == ["H", "H"]
    assert frame["pbc"] == [True, True, True]
    assert frame["energy"] == -1000
    assert frame["fmax"] == 12
    np.testing.assert_allclose(frame["positions"], [[1.1, 0, 0], [1.85, 0, 0]], atol=5e-5)

    # Read across a native chunk boundary.
    header, body = _binary(_get(client, "frames.bin", path, start=7, count=3).content)
    assert (header["start"], header["count"], header["n_frames_total"]) == (7, 3, n_frames)
    assert header["topology_stable"] is True
    np.testing.assert_allclose(_array(header, body, "positions", "<f4")[:, 0, 0], [0.7, 0.8, 0.9], atol=5e-5)
    np.testing.assert_array_equal(_array(header, body, "energy", "<f4"), energies[7:10])
    np.testing.assert_array_equal(_array(header, body, "fmax", "<f4"), fmaxes[7:10])

    stream = _get(client, "frames.stream", path, chunk=7)
    assert stream.headers["content-type"].startswith("text/event-stream")
    received = 0
    stream_frames = None
    for block in stream.text.strip().split("\n\n"):
        event, data = block.splitlines()
        if event == "event: done":
            stream_frames = json.loads(data.removeprefix("data: "))["n_frames"]
            continue
        assert event == "event: chunk", block
        assert stream_frames is None
        header, body = _binary(base64.b64decode(data.removeprefix("data: ")))
        assert header["start"] == received
        assert 0 < header["count"] <= 7
        end = received + header["count"]
        np.testing.assert_allclose(_array(header, body, "positions", "<f4")[:, 0, 0], np.arange(received, end) / 10, atol=5e-5)
        received = end
    assert received == stream_frames == n_frames

    metrics = _get(client, "metrics", path, points=16).json()
    assert metrics["n_frames"] == n_frames
    assert metrics["available"] is True and metrics["sampled"] is True
    for key, values in [("energy", energies), ("fmax", fmaxes)]:
        series = metrics[key]
        indices = series["indices"]
        assert 0 < len(indices) <= 16
        assert indices == sorted(set(indices))
        assert series["values"] == pytest.approx([values[i] for i in indices])
        assert (series["min_frame"], series["min_value"]) == (int(np.argmin(values)), min(values))
        assert (series["max_frame"], series["max_value"]) == (int(np.argmax(values)), max(values))

    common = {"path": str(path), "frame_index": 3, "bond_scale": 1.3}
    fragment = client.post(f"{ASE_API}/fragments", json={**common, "mode": "connected", "seed_atoms": [0]})
    assert fragment.status_code == 200, fragment.text
    assert fragment.json()["atom_indices"] == [0, 1]
    dynamic = client.post(
        f"{ASE_API}/dynamic-display",
        json={**common, "default_style": "stick", "rules": [
            {"id": "hide-hydrogen", "type": "formula", "style": "hidden", "formulas": ["H2"], "enabled": True},
        ]},
    )
    assert dynamic.status_code == 200, dynamic.text
    assert dynamic.json()["atom_modes"] == [4, 4]
    assert dynamic.json()["rule_match_counts"] == {"hide-hydrogen": 2}

    with flashtraj.Writer(path, mode="a") as writer:
        from backend.app.services.structure_readers import READER_POOL

        with READER_POOL.acquire_flashtraj(
            path, num_threads=2, cache_chunks=4, cache_max_bytes=32 * 1024 * 1024,
        ) as before_append:
            assert before_append.n_frames == n_frames
            # Warm C++ LRU cache with a single-frame read before appending.
            before_append.read_frame_data(0)
            stats_before = before_append.reader.cache_stats()
            assert stats_before.entries >= 1

        push(writer, n_frames, -2000.0, 250.0)
        writer.flush()

        # Append-only growth refreshes in place, preserving handle identity and C++ LRU cache.
        with READER_POOL.acquire_flashtraj(
            path, num_threads=2, cache_chunks=4, cache_max_bytes=32 * 1024 * 1024,
        ) as after_append:
            assert after_append is before_append
            assert after_append.n_frames == n_frames + 1
            after_append.read_frame_data(0)
            assert after_append.reader.cache_stats().hits >= stats_before.hits + 1

        preview = _get(client, "preview", path).json()
        assert preview["n_frames"] == n_frames + 1
        assert preview["initial_frame_index"] == n_frames
        assert preview["frame"]["energy"] == -2000.0
        frame = _get(client, "frame", path, index=n_frames).json()
        assert frame["fmax"] == 250.0
        metrics = _get(client, "metrics", path, points=16).json()
        assert metrics["n_frames"] == n_frames + 1
        assert metrics["energy"]["min_frame"] == n_frames
        assert metrics["fmax"]["max_frame"] == n_frames

    # Prime chunk_frames > binary_chunk_frames must not collapse preferred_chunk_frames to 1.
    prime_path = tmp_path / "prime.ftraj"
    with flashtraj.Writer(prime_path, atomic_numbers=[1], pbc=[True, True, True], chunk_frames=37) as writer:
        writer.push([[0.0, 0.0, 0.0]], np.diag([10.0, 10.0, 10.0]), -1.0)
    prime_preview = _get(client, "preview", prime_path).json()
    assert prime_preview["preferred_chunk_frames"] == 32

    # Native CWS1 binary stream bypasses SSE/Base64/Brotli and omits empty tags/fixed_mask.
    bin_stream = client.get(
        f"{ASE_API}/frames.bin-stream",
        params={"path": str(path), "chunk": 16},
        headers={"Accept-Encoding": "br"},
    )
    assert bin_stream.status_code == 200
    assert bin_stream.headers["content-type"].startswith("application/vnd.chemssh.structure+stream")
    assert bin_stream.headers.get("content-encoding") != "br"
    raw = bin_stream.content
    assert raw[:4] == b"CWS1"
    cursor = 4
    received_bin = 0
    done_total = None
    while cursor < len(raw):
        rec_type, rec_len = struct.unpack_from("<BI", raw, cursor)
        cursor += 5
        rec_payload = raw[cursor:cursor + rec_len]
        cursor += rec_len
        if rec_type == 1:
            header, body = _binary(rec_payload)
            assert header["start"] == received_bin
            assert "tags" not in header["arrays"]
            assert "fixed_mask" not in header["arrays"]
            end = received_bin + header["count"]
            np.testing.assert_allclose(
                _array(header, body, "positions", "<f4")[:, 0, 0],
                np.arange(received_bin, end) / 10,
                atol=5e-5,
            )
            received_bin = end
        elif rec_type == 2:
            done_total = json.loads(rec_payload)["n_frames"]
        else:
            raise AssertionError(f"Unexpected CWS1 record type {rec_type}: {rec_payload!r}")
    assert cursor == len(raw)
    assert received_bin == done_total == n_frames + 1


def test_binary_stream_endpoint_omits_zero_arrays_and_handles_traj_and_variable_db(client, tmp_path):
    traj_path = tmp_path / "plain.traj"
    write(traj_path, [Atoms("H2", positions=[[i, 0, 0], [i, 0, 1]]) for i in range(5)])
    resp = client.get(
        f"{ASE_API}/frames.bin-stream",
        params={"path": str(traj_path), "chunk": 3},
        headers={"Accept-Encoding": "br"},
    )
    assert resp.status_code == 200
    assert resp.headers.get("content-encoding") != "br"
    raw = resp.content
    assert raw[:4] == b"CWS1"
    cursor = 4
    seen_frames = 0
    done_frames = None
    while cursor < len(raw):
        rec_type, rec_len = struct.unpack_from("<BI", raw, cursor)
        cursor += 5
        payload = raw[cursor:cursor + rec_len]
        cursor += rec_len
        if rec_type == 1:
            header, body = _binary(payload)
            assert "tags" not in header["arrays"]
            assert "fixed_mask" not in header["arrays"]
            pos = _array(header, body, "positions", "<f4")
            assert pos[:, 0, 0].tolist() == list(range(seen_frames, seen_frames + header["count"]))
            seen_frames += header["count"]
        elif rec_type == 2:
            done_frames = json.loads(payload)["n_frames"]
        else:
            raise AssertionError(f"Unexpected record type {rec_type}")
    assert seen_frames == done_frames == 5

    # Variable-topology DB also streams cleanly through CWS1.
    db_path = tmp_path / "var.db"
    with connect(db_path) as db:
        db.write(Atoms("H", positions=[[0, 0, 0]]))
        db.write(Atoms("H2", positions=[[1, 0, 0], [2, 0, 0]]))
    db_resp = client.get(f"{ASE_API}/frames.bin-stream", params={"path": str(db_path), "chunk": 4})
    assert db_resp.status_code == 200
    raw = db_resp.content
    assert raw[:4] == b"CWS1"
    rec_type, rec_len = struct.unpack_from("<BI", raw, 4)
    assert rec_type == 1
    header, _ = _binary(raw[9:9 + rec_len])
    assert header["frame_encoding"] == "variable-atoms-v1"
    assert header["count"] == 2


def _cws_records(raw: bytes):
    assert raw[:4] == b"CWS1"
    cursor = 4
    records = []
    while cursor < len(raw):
        kind, size = struct.unpack_from("<BI", raw, cursor)
        cursor += 5
        assert size <= len(raw) - cursor
        records.append((kind, raw[cursor:cursor + size]))
        cursor += size
    return records


def _store_stream_frames(tmp_path, kind, positions):
    path = tmp_path / f"movie.{kind}"
    if kind == "traj":
        write(path, [Atoms("HO", positions=frame) for frame in positions])
    elif kind == "ftraj":
        flashtraj = pytest.importorskip("flashtraj")
        with flashtraj.Writer(path, atomic_numbers=[1, 8], pbc=[True] * 3, chunk_frames=3) as writer:
            for i, frame in enumerate(positions):
                writer.push(frame, np.diag([10., 10., 10.]), -float(i))
    else:
        with connect(path) as database:
            for i, frame in enumerate(positions):
                n = 1 + (i % 2)
                database.write(Atoms("HO"[:n], positions=frame[:n]))
    return path


def _stream_positions(header, body):
    if "positions_encoding" not in header:
        return _array(header, body, "positions", "<f4")
    assert header["positions_encoding"] == "qdelta16-split-v1"
    assert header["positions_scale"] == 1000.0
    assert "positions" not in header["arrays"]
    q0 = _array(header, body, "positions_q0", "<i4").astype(np.int64)
    low, high = _array(header, body, "positions_qdelta_split", "u1").astype(np.int32)
    assert low.shape == high.shape == (header["count"] - 1, *q0.shape)
    signed_deltas = (low | (high << 8)).astype("<i2")
    absolute = np.concatenate([q0[None], q0[None] + np.cumsum(signed_deltas, axis=0)])
    return absolute / header["positions_scale"]


@pytest.mark.parametrize("kind", ["traj", "ftraj"])
def test_qdelta16_brotli_stream_roundtrips_frames(client, tmp_path, kind):
    brotli = pytest.importorskip("brotli")
    positions = np.array([
        [[-1.23456 + i * 0.31637, 2.87654, -i * 0.39123], [0.12345, 1.01234, -1.14321 + i * 0.42135]]
        for i in range(6)
    ])
    path = _store_stream_frames(tmp_path, kind, positions)
    with client.stream(
        "GET", f"{ASE_API}/frames.bin-stream",
        params={"path": str(path), "chunk": 4, "codec": "qdelta16"}, headers={"Accept-Encoding": "br"},
    ) as response:
        assert response.status_code == 200
        assert response.headers["content-encoding"] == "br"
        assert "accept-encoding" in {item.strip() for item in response.headers["vary"].lower().split(",")}
        assert response.headers["x-chemssh-stream-codec"] == "qdelta16"
        assert response.headers["x-chemssh-stream-stride"] == "1"
        records = _cws_records(brotli.decompress(b"".join(response.iter_raw())))
    assert [kind for kind, _ in records] == [1, 1, 2]
    offset = 0
    for _, payload in records[:-1]:
        header, body = _binary(payload)
        assert header["start"] == offset
        assert header["positions_encoding"] == "qdelta16-split-v1"
        assert "frame_indices" not in header["arrays"]
        end = offset + header["count"]
        np.testing.assert_allclose(_stream_positions(header, body), positions[offset:end], rtol=0, atol=0.001)
        offset = end
    assert offset == json.loads(records[-1][1])["n_frames"] == len(positions)


@pytest.mark.parametrize("xs", [[0.12345, 35.12345], [-2147483.5, 2147483.5], [2147484.0, 2147484.0]])
def test_qdelta16_overflow_falls_back_without_encoding_headers(client, tmp_path, xs):
    positions = np.asarray([[[x, 0, 0], [0, 0, 1]] for x in xs])
    path = _store_stream_frames(tmp_path, "traj", positions)
    response = client.get(
        f"{ASE_API}/frames.bin-stream", params={"path": str(path), "codec": "qdelta16"},
        headers={"Accept-Encoding": "br;q=0, *;q=1"},
    )
    assert response.status_code == 200
    assert "content-encoding" not in response.headers
    assert "accept-encoding" in {item.strip() for item in response.headers["vary"].lower().split(",")}
    records = _cws_records(response.content)
    assert [kind for kind, _ in records] == [1, 2]
    header, body = _binary(records[0][1])
    assert "positions_scale" not in header
    assert "positions_encoding" not in header
    assert "positions_q0" not in header["arrays"]
    assert "positions_qdelta_split" not in header["arrays"]
    np.testing.assert_array_equal(_stream_positions(header, body), positions.astype("<f4"))


def _stream_records(endpoint: str, response) -> list[tuple[int, bytes]]:
    if endpoint == "frames.bin-stream":
        return _cws_records(response.content)
    records = []
    for block in response.text.strip().split("\n\n"):
        event, data = block.splitlines()
        data = data.removeprefix("data: ")
        if event == "event: chunk":
            records.append((1, base64.b64decode(data)))
        elif event == "event: done":
            records.append((2, data.encode("utf-8")))
        else:
            pytest.fail(block)
    return records


@pytest.mark.parametrize("endpoint", ["frames.bin-stream", "frames.stream"])
def test_stream_resume_and_out_of_range(client, tmp_path, endpoint):
    path = _store_stream_frames(tmp_path, "traj", np.array([[[i, 0, 0], [i, 0, 1]] for i in range(6)]))
    for start, stride, expected in [(3, 1, [3, 4, 5]), (6, 1, []), (20, 3, [])]:
        response = _get(client, endpoint, path, chunk=2, start=start, stride=stride)
        assert response.headers["x-chemssh-stream-codec"] == "raw"
        assert response.headers["x-chemssh-stream-stride"] == str(stride)
        records = _stream_records(endpoint, response)
        seen = []
        for kind, payload in records[:-1]:
            assert kind == 1
            header, body = _binary(payload)
            assert "frame_indices" not in header["arrays"]
            assert header["start"] == start + len(seen)
            seen.extend(_stream_positions(header, body)[:, 0, 0].tolist())
        assert seen == expected
        assert records[-1][0] == 2 and json.loads(records[-1][1]) == {"n_frames": 6}

    for params in ({"start": -1}, {"stride": 0}, {"stride": 10001}, {"codec": "invalid"}):
        response = client.get(f"{ASE_API}/{endpoint}", params={"path": str(path), **params})
        assert response.status_code == 422


@pytest.mark.parametrize("endpoint", ["frames.bin-stream", "frames.stream"])
@pytest.mark.parametrize("kind", ["traj", "ftraj", "db"])
@pytest.mark.parametrize("stride, expected", [(3, [1, 4, 7, 9]), (4, [1, 5, 9]), (10000, [1, 9])])
def test_sparse_stream_includes_final_frame_once(client, tmp_path, monkeypatch, endpoint, kind, stride, expected):
    from backend.app.services.structure_readers import FlashtrajHandle, SqliteDbHandle, UlmTrajectoryHandle

    frames = np.array([[[i, 0, 0], [i, 0, 1]] for i in range(10)])
    path = _store_stream_frames(tmp_path, kind, frames)
    _get(client, "preview", path)  # Exclude summary metadata reads from the tracing below.
    trace = []
    reader = {"traj": UlmTrajectoryHandle, "ftraj": FlashtrajHandle, "db": SqliteDbHandle}[kind]
    method = "read_selected_chunk_arrays" if kind == "ftraj" else "read_frame_data"
    original = getattr(reader, method)

    def traced(handle, selection):
        if isinstance(selection, slice):
            trace.extend(range(*selection.indices(len(frames))))
        elif isinstance(selection, list):
            trace.extend(selection)
        else:
            trace.append(selection)
        return original(handle, selection)

    monkeypatch.setattr(reader, method, traced)
    response = _get(client, endpoint, path, start=1, stride=stride, chunk=2, codec="qdelta16")
    assert trace == expected
    assert response.headers["x-chemssh-stream-codec"] == "qdelta16"
    assert response.headers["x-chemssh-stream-stride"] == str(stride)
    records = _stream_records(endpoint, response)
    assert records[-1][0] == 2, records[-1]
    seen = []
    for record_type, payload in records[:-1]:
        assert record_type == 1
        header, body = _binary(payload)
        indices = _array(header, body, "frame_indices", "<i4")
        assert indices.shape == (header["count"],)
        assert 0 < header["count"] <= 2
        assert header["n_frames_total"] == 10
        assert header["start"] == indices[0]
        seen.extend(indices.tolist())
        coords = _stream_positions(header, body)
        if kind == "db" and (len(indices) == 2 and (indices[0] % 2 != indices[1] % 2)):
            assert header["frame_encoding"] == "variable-atoms-v1"
            assert "positions_encoding" not in header
            counts = _array(header, body, "frame_atom_counts", "<i4")
            np.testing.assert_array_equal(counts, 1 + indices % 2)
            coords = coords[np.r_[0, counts[:-1].cumsum()]]
        else:
            if len(indices) == 1:
                assert "positions_encoding" not in header
            else:
                assert header["positions_encoding"] == "qdelta16-split-v1"
            coords = coords[:, 0]
        np.testing.assert_allclose(coords[:, 0], indices, rtol=0, atol=0.001)
    assert seen == expected
    assert records[-1][0] == 2 and json.loads(records[-1][1]) == {"n_frames": 10}
