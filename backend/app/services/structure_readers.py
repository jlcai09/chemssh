"""Pooled, read-only handles for the indexed structure formats."""
from __future__ import annotations

import atexit
import logging
import math
import sqlite3
import threading
import time
from collections import OrderedDict
from collections.abc import Callable, Iterator, Sequence
from contextlib import AbstractContextManager, ExitStack, contextmanager
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Any, Protocol, TypeVar, cast

import numpy as np
from ase import Atoms
from ase.data import chemical_symbols
from ase.io import ulm

from backend.app.core.errors import AppError
from backend.app.models.structure import AseMetricsPointSeries, AseMetricsResponse

if TYPE_CHECKING:
    from backend.app.services.structure_service import FrameData, StructureChunkArrays


logger = logging.getLogger(__name__)
_FLOAT32 = np.dtype("<f4")
_INT32 = np.dtype("<i4")
_SQLITE_MAX_IDS = 900
_Pbc = tuple[bool, bool, bool]


def _pbc(values: Any) -> _Pbc:
    a, b, c = np.asarray(values, dtype=bool).reshape(-1)
    return bool(a), bool(b), bool(c)


def _symbols(numbers: np.ndarray) -> tuple[str, ...]:
    return tuple(chemical_symbols[number] for number in numbers.tolist())


def _force_max(forces: Any, n_atoms: int, fixed_indices: tuple[int, ...]) -> float | None:
    if forces is None or n_atoms == 0:
        return None
    array = np.asarray(forces, dtype=np.float64)
    if array.shape != (n_atoms, 3):
        return None
    if fixed_indices:
        movable = np.ones(n_atoms, dtype=bool)
        movable[list(fixed_indices)] = False
        array = array[movable]
        if not array.size:
            return None
    maximum = math.sqrt(float(np.einsum("ij,ij->i", array, array).max()))
    return maximum if np.isfinite(maximum) else None


def _allocate_chunk(
    count: int, numbers: np.ndarray, symbols: tuple[str, ...], pbc: _Pbc,
) -> StructureChunkArrays:
    from backend.app.services.structure_service import StructureChunkArrays

    n_atoms = len(numbers)
    return StructureChunkArrays(
        count=count,
        positions=np.empty((count, n_atoms, 3), dtype=_FLOAT32),
        cells=np.empty((count, 3, 3), dtype=_FLOAT32),
        tags=None,
        fixed_mask=None,
        energy=np.full(count, np.nan, dtype=_FLOAT32),
        fmax=np.full(count, np.nan, dtype=_FLOAT32),
        numbers=numbers,
        symbols=symbols,
        pbc=pbc,
    )


@dataclass(frozen=True)
class _TrajectoryHeader:
    numbers: np.ndarray
    symbols: tuple[str, ...]
    pbc: _Pbc
    raw_constraints: Any
    constraints: list[Any]
    fixed_indices: tuple[int, ...]
    adjusts_energy: bool

    @classmethod
    def read(cls, frame: Any) -> _TrajectoryHeader:
        from backend.app.services.structure_service import (
            _decode_constraints,
            _extract_fixed_indices_from_constraints,
        )

        numbers = np.asarray(frame.numbers, dtype=np.int32)
        numbers.setflags(write=False)
        raw_constraints = frame.get("constraints", "[]")
        constraints = _decode_constraints(raw_constraints)
        return cls(
            numbers=numbers,
            symbols=_symbols(numbers),
            pbc=_pbc(frame.pbc),
            raw_constraints=raw_constraints,
            constraints=constraints,
            fixed_indices=tuple(_extract_fixed_indices_from_constraints(constraints, len(numbers))),
            adjusts_energy=any(callable(getattr(c, "adjust_potential_energy", None)) for c in constraints),
        )


class UlmTrajectoryHandle:
    def __init__(self, path: Path) -> None:
        # ULM's Reader can fail parsing the first item during construction. Own
        # the file separately so that failure always closes the descriptor.
        self._file = path.open("rb")
        try:
            self.backend = ulm.open(self._file, "r")
            if self.backend.get_tag() != "ASE-Trajectory":
                raise OSError("This is not an ASE trajectory file")
            self.n_frames = len(self.backend)
            self._header = _TrajectoryHeader.read(self.backend) if self.n_frames else None
        except BaseException:
            self._file.close()
            raise

    @property
    def closed(self) -> bool:
        return self._file.closed

    def close(self) -> None:
        try:
            self.backend.close()
        finally:
            self._file.close()

    def __len__(self) -> int:
        return self.n_frames

    @property
    def header_numbers(self) -> np.ndarray:
        return self._header.numbers if self._header is not None else np.empty(0, dtype=np.int32)

    @property
    def header_n_atoms(self) -> int:
        return len(self._header.numbers) if self._header is not None else 0

    def _frame_and_header(self, index: int) -> tuple[Any, _TrajectoryHeader]:
        if not -self.n_frames <= index < self.n_frames or self._header is None:
            raise IndexError(index)
        # The first item is also the file header; reuse its decoded metadata.
        if index in (0, -self.n_frames):
            return self.backend, self._header
        frame = self.backend[index]
        header = _TrajectoryHeader.read(frame) if "numbers" in frame else self._header
        return frame, header

    @staticmethod
    def _metrics(
        frame: Any, header: _TrajectoryHeader, positions: np.ndarray, cell: np.ndarray,
    ) -> tuple[float | None, float | None]:
        from backend.app.services.structure_service import _apply_constraint_energy_correction, _safe_float

        calc = frame.get("calculator")
        if calc is None:
            return None, None
        energy = _safe_float(calc.get("energy"))
        if energy is None:
            energy = _safe_float(calc.get("free_energy"))
        if energy is not None and header.adjusts_energy:
            # Only energy-adjusting constraints need a materialized Atoms.
            atoms = Atoms(
                positions=positions, numbers=header.numbers, cell=cell, pbc=header.pbc,
                constraint=header.constraints,
            )
            energy = _apply_constraint_energy_correction(energy, atoms)
        fmax = _force_max(calc.get("forces"), len(header.numbers), header.fixed_indices)
        return energy, fmax

    def read_frame_data(self, index: int) -> FrameData:
        from backend.app.services.structure_service import FrameData

        frame, header = self._frame_and_header(index)
        positions, cell = frame.positions, frame.cell
        energy, fmax = self._metrics(frame, header, positions, cell)
        tags = frame.get("tags")
        return FrameData(
            positions=np.asarray(positions, dtype=_FLOAT32),
            numbers=header.numbers,
            symbols=header.symbols,
            cell=np.asarray(cell, dtype=_FLOAT32),
            pbc=header.pbc,
            tags=None if tags is None else np.asarray(tags, dtype=np.int32),
            fixed_indices=header.fixed_indices,
            energy=energy,
            fmax=fmax,
        )

    def read_frame_range(self, start: int, end: int) -> list[FrameData]:
        return [self.read_frame_data(index) for index in range(start, min(end, self.n_frames))]

    def read_fixed_chunk_arrays(self, start: int, count: int) -> StructureChunkArrays | None:
        from backend.app.services.structure_service import StructureChunkArrays

        header = self._header
        if header is None or start < 0 or count <= 0 or start + count > self.n_frames:
            return None
        n_atoms = len(header.numbers)
        positions_out = np.empty((count, n_atoms, 3), dtype=_FLOAT32)
        cells_out = np.empty((count, 3, 3), dtype=_FLOAT32)
        tags_out: np.ndarray | None = None
        fixed_mask_out: np.ndarray | None = None
        energy_out = np.full(count, np.nan, dtype=_FLOAT32)
        fmax_out = np.full(count, np.nan, dtype=_FLOAT32)
        for slot, index in enumerate(range(start, start + count)):
            frame, frame_header = self._frame_and_header(index)
            if frame_header is not header and (
                frame_header.pbc != header.pbc or not np.array_equal(frame_header.numbers, header.numbers)
            ):
                return None
            positions, cell = frame.positions, frame.cell
            if positions.shape != (n_atoms, 3) or np.shape(cell) != (3, 3):
                raise ValueError("ASE trajectory frame has invalid coordinate arrays")
            positions_out[slot] = positions
            cells_out[slot] = cell
            if (tags := frame.get("tags")) is not None:
                if np.shape(tags) != (n_atoms,):
                    raise ValueError("ASE trajectory frame has invalid atom tags")
                if tags_out is None:
                    tags_arr = np.asarray(tags, dtype=_INT32)
                    if np.any(tags_arr):
                        tags_out = np.zeros((count, n_atoms), dtype=_INT32)
                        tags_out[slot] = tags_arr
                else:
                    tags_out[slot] = tags
            if frame_header.fixed_indices:
                if fixed_mask_out is None:
                    fixed_mask_out = np.zeros((count, n_atoms), dtype=np.uint8)
                fixed_mask_out[slot, list(frame_header.fixed_indices)] = 1
            energy, fmax = self._metrics(frame, frame_header, positions, cell)
            if energy is not None:
                energy_out[slot] = energy
            if fmax is not None:
                fmax_out[slot] = fmax
        return StructureChunkArrays(
            count=count,
            positions=positions_out,
            cells=cells_out,
            tags=tags_out,
            fixed_mask=fixed_mask_out,
            energy=energy_out,
            fmax=fmax_out,
            numbers=header.numbers,
            symbols=header.symbols,
            pbc=header.pbc,
        )


class _UnsupportedSQLite(Exception):
    pass


class SqliteDbHandle:
    _geometry = ("numbers", "positions", "cell", "pbc")
    _frame_columns = (*_geometry, "tags", "constraints", "energy", "free_energy", "forces", "fmax")
    _metric_columns = ("energy", "free_energy", "fmax")

    def __init__(self, path: Path) -> None:
        self.path = path
        self.connection = sqlite3.connect(f"{path.as_uri()}?mode=ro", uri=True, check_same_thread=False)
        self.closed = False
        try:
            self.connection.row_factory = sqlite3.Row
            schema = self.connection.execute("PRAGMA table_info(systems)").fetchall()
            self._columns = {row["name"].lower() for row in schema}
            if not {"id", *self._geometry}.issubset(self._columns):
                raise _UnsupportedSQLite("Missing ASE SQLite systems columns")
            self.row_ids = tuple(row[0] for row in self.connection.execute("SELECT id FROM systems ORDER BY id"))
            self.n_frames = len(self.row_ids)
        except BaseException:
            self.connection.close()
            raise

    def close(self) -> None:
        self.connection.close()
        self.closed = True

    def __len__(self) -> int:
        return self.n_frames

    def _projection(self, columns: tuple[str, ...]) -> str:
        # All identifiers come from static declarations; values use parameters.
        return ", ".join(f'"{c}"' if c in self._columns else f'NULL AS "{c}"' for c in columns)

    def _rows(self, ids: tuple[int, ...]) -> Iterator[sqlite3.Row]:
        projection = self._projection(self._frame_columns)
        for start in range(0, len(ids), _SQLITE_MAX_IDS):
            batch = ids[start:start + _SQLITE_MAX_IDS]
            placeholders = ", ".join("?" for _ in batch)
            rows = self.connection.execute(
                f"SELECT {projection} FROM systems WHERE id IN ({placeholders}) ORDER BY id", batch,
            ).fetchall()
            if len(rows) != len(batch):
                raise ValueError("ASE database rows changed during the read")
            yield from rows

    @staticmethod
    def _frame_data(row: sqlite3.Row) -> FrameData:
        from backend.app.services.structure_service import (
            FrameData,
            _decode_constraints,
            _extract_fixed_indices_from_constraints,
            _safe_float,
        )

        numbers = np.frombuffer(row["numbers"], dtype=_INT32)
        n_atoms = len(numbers)
        positions = np.frombuffer(row["positions"], dtype="<f8").reshape(n_atoms, 3).astype(_FLOAT32)
        cell = np.frombuffer(row["cell"], dtype="<f8").reshape(3, 3).astype(_FLOAT32)
        pbc_mask = int(row["pbc"] or 0)
        tags = row["tags"]
        constraints = _decode_constraints(row["constraints"])
        fixed_indices = tuple(_extract_fixed_indices_from_constraints(constraints, n_atoms))
        energy = _safe_float(row["energy"])
        if energy is None:
            energy = _safe_float(row["free_energy"])
        forces = row["forces"]
        fmax = (
            _safe_float(row["fmax"]) if forces is None
            else _force_max(np.frombuffer(forces, dtype="<f8").reshape(-1, 3), n_atoms, fixed_indices)
        )
        return FrameData(
            positions=positions,
            numbers=numbers,
            symbols=_symbols(numbers),
            cell=cell,
            pbc=(bool(pbc_mask & 1), bool(pbc_mask & 2), bool(pbc_mask & 4)),
            tags=None if tags is None else np.frombuffer(tags, dtype=_INT32),
            fixed_indices=fixed_indices,
            energy=energy,
            fmax=fmax,
        )

    def read_frame_data(self, index: int) -> FrameData:
        return self._frame_data(next(self._rows((self.row_ids[index],))))

    def read_frame_range(self, start: int, end: int) -> list[FrameData]:
        return [self._frame_data(row) for row in self._rows(self.row_ids[start:end])]

    def read_metrics(self, points: int) -> AseMetricsResponse:
        from backend.app.services.structure_service import _safe_float

        energies = np.full(self.n_frames, np.nan, dtype=np.float64)
        fmax_values = np.full_like(energies, np.nan)
        projection = self._projection(self._metric_columns)
        row_count = 0
        for index, row in enumerate(self.connection.execute(f"SELECT id, {projection} FROM systems ORDER BY id")):
            if index >= self.n_frames or row[0] != self.row_ids[index]:
                raise ValueError("ASE database rows changed during the read")
            row_count += 1
            energy = _safe_float(row["energy"])
            if energy is None:
                energy = _safe_float(row["free_energy"])
            if energy is not None:
                energies[index] = energy
            if (fmax := _safe_float(row["fmax"])) is not None:
                fmax_values[index] = fmax
        if row_count != self.n_frames:
            raise ValueError("ASE database rows changed during the read")
        energy_series, energy_sampled = downsample_metric_series(energies, points)
        fmax_series, fmax_sampled = downsample_metric_series(fmax_values, points)
        return AseMetricsResponse(
            path=str(self.path), format="db", n_frames=self.n_frames,
            energy=energy_series, fmax=fmax_series, sampled=energy_sampled or fmax_sampled,
        )


class FlashtrajHandle:
    def __init__(self, path: Path, *, num_threads: int, cache_chunks: int, cache_max_bytes: int) -> None:
        try:
            from flashtraj import Reader
        except ImportError as exc:
            raise AppError(
                "FLASHTRAJ_UNAVAILABLE",
                "FlashTraj (.ftraj) preview requires the 'flashtraj' Python package installed in the backend environment",
                501,
            ) from exc

        self.path = path
        self.reader = Reader(
            str(path), num_threads=num_threads, verify_crc=True,
            cache_chunks=cache_chunks, cache_max_bytes=cache_max_bytes,
        )
        try:
            self.n_atoms = int(self.reader.n_atoms)
            self.chunk_frames = int(self.reader.chunk_frames)
            self.numbers = np.asarray(self.reader.atomic_numbers, dtype=np.int32)
            self.numbers.setflags(write=False)
            self.symbols = _symbols(self.numbers)
            self.pbc = _pbc(self.reader.pbc)
        except BaseException:
            self.reader.close()
            raise

    @property
    def n_frames(self) -> int:
        return int(self.reader.n_frames)

    @property
    def had_truncated_tail(self) -> bool:
        return bool(self.reader.had_truncated_tail)

    @property
    def closed(self) -> bool:
        return not self.reader.is_open

    def __len__(self) -> int:
        return self.n_frames

    def close(self) -> None:
        self.reader.close()

    def refresh(self) -> None:
        self.reader.refresh()

    def _frame_data(self, positions: Any, cell: Any, energy: Any, fmax: Any) -> FrameData:
        from backend.app.services.structure_service import FrameData, _safe_float

        return FrameData(
            positions=np.asarray(positions, dtype=_FLOAT32),
            numbers=self.numbers,
            symbols=self.symbols,
            cell=np.asarray(cell, dtype=_FLOAT32),
            pbc=self.pbc,
            energy=_safe_float(energy),
            fmax=_safe_float(fmax),
        )

    def read_frame_data(self, index: int) -> FrameData:
        frame = self.reader.read_frame(index, include_forces=False, dtype="float32")
        return self._frame_data(frame["positions"], frame["cell"], frame.get("energy"), frame.get("fmax"))

    def read_frame_range(self, start: int, end: int) -> list[FrameData]:
        batch = self.reader.read_batch(slice(start, end), include_forces=False, dtype="float32")
        fmax = batch.get("fmax")
        return [
            self._frame_data(positions, cell, energy, fmax[slot] if fmax is not None else None)
            for slot, (positions, cell, energy) in enumerate(zip(batch["positions"], batch["cells"], batch["energies"]))
        ]

    def read_fixed_chunk_arrays(self, start: int, count: int) -> StructureChunkArrays:
        return self.read_selected_chunk_arrays(slice(start, start + count))

    def read_selected_chunk_arrays(self, indices: list[int] | slice) -> StructureChunkArrays:
        from backend.app.services.structure_service import StructureChunkArrays

        batch = self.reader.read_batch(indices, include_forces=False, dtype="float32")
        positions = np.asarray(batch["positions"], dtype=_FLOAT32)
        count = len(positions)
        energy = _finite_float32_array(batch["energies"])
        fmax = (
            np.full(count, np.nan, dtype=_FLOAT32)
            if batch.get("fmax") is None else _finite_float32_array(batch["fmax"])
        )
        return StructureChunkArrays(
            count=count,
            positions=positions,
            cells=np.asarray(batch["cells"], dtype=_FLOAT32),
            tags=None,
            fixed_mask=None,
            energy=energy,
            fmax=fmax,
            numbers=self.numbers,
            symbols=self.symbols,
            pbc=self.pbc,
        )

    def read_metrics(self, points: int) -> AseMetricsResponse:
        metrics = self.reader.downsample_metrics(points=points)
        indices = np.asarray(metrics["indices"])
        n_frames = int(metrics["n_frames"])
        return AseMetricsResponse(
            path=str(self.path), format="flashtraj", n_frames=n_frames, sampled=len(indices) < n_frames,
            energy=_flash_metric_series(indices, metrics.get("energies"), metrics, "energy"),
            fmax=(
                _flash_metric_series(indices, metrics.get("fmax"), metrics, "fmax")
                if metrics.get("has_fmax") else None
            ),
        )


def _finite_float32_array(values: Any) -> np.ndarray:
    with np.errstate(over="ignore", invalid="ignore"):
        array = np.asarray(values, dtype=_FLOAT32)
    if not (finite := np.isfinite(array)).all():
        array = array.copy()
        array[~finite] = np.nan
    return array


def _flash_metric_series(
    indices: np.ndarray, values: Any, metrics: dict[str, Any], key: str,
) -> AseMetricsPointSeries | None:
    from backend.app.services.structure_service import _safe_float

    if values is None:
        return None
    values = np.asarray(values)
    finite = np.isfinite(values)
    if not finite.any():
        return None
    min_value = _safe_float(metrics.get(f"{key}_min"))
    max_value = _safe_float(metrics.get(f"{key}_max"))
    raw_min_frame = metrics.get(f"{key}_min_frame")
    raw_max_frame = metrics.get(f"{key}_max_frame")
    return AseMetricsPointSeries(
        indices=indices[finite].tolist(), values=values[finite].tolist(),
        min_frame=int(raw_min_frame) if min_value is not None and raw_min_frame is not None and int(raw_min_frame) >= 0 else None,
        min_value=min_value,
        max_frame=int(raw_max_frame) if max_value is not None and raw_max_frame is not None and int(raw_max_frame) >= 0 else None,
        max_value=max_value,
    )


def downsample_metric_series(
    values: Sequence[float | None] | np.ndarray, points: int,
) -> tuple[AseMetricsPointSeries | None, bool]:
    """Sample minima and maxima in uniform frame buckets, ignoring missing values."""
    if points < 1:
        raise ValueError("points must be positive")
    array = np.asarray(values, dtype=np.float64)
    finite_indices = np.flatnonzero(np.isfinite(array))
    if not finite_indices.size:
        return None, False
    finite_values = array[finite_indices]
    min_frame = int(finite_indices[np.argmin(finite_values)])
    max_frame = int(finite_indices[np.argmax(finite_values)])
    sampled = len(finite_indices) > points
    if sampled:
        buckets = max(1, points // 2)
        selected = {int(finite_indices[0]), int(finite_indices[-1]), min_frame, max_frame}
        bounds = np.arange(buckets + 1, dtype=np.int64) * len(array) // buckets
        offsets = np.searchsorted(finite_indices, bounds)
        for start, end in zip(offsets[:-1], offsets[1:]):
            if start == end:
                continue
            local = finite_values[start:end]
            selected.add(int(finite_indices[start + np.argmin(local)]))
            selected.add(int(finite_indices[start + np.argmax(local)]))
        indices = np.asarray(sorted(selected), dtype=np.intp)
    else:
        indices = finite_indices
    return AseMetricsPointSeries(
        indices=indices.tolist(), values=array[indices].tolist(),
        min_frame=min_frame, min_value=float(array[min_frame]),
        max_frame=max_frame, max_value=float(array[max_frame]),
    ), sampled


class _Closeable(Protocol):
    @property
    def closed(self) -> bool: ...

    def close(self) -> None: ...


_ReaderT = TypeVar("_ReaderT", bound=_Closeable)
_Key = tuple[str, Path, tuple[int, ...]]
_Signature = tuple[int, ...]


@dataclass(eq=False)
class _Entry:
    lock: threading.RLock = field(default_factory=threading.RLock)
    handle: _Closeable | None = None
    signature: _Signature | None = None
    refcount: int = 0
    evicted: bool = False
    last_used: float = field(default_factory=time.monotonic)


def _native_signature(path: Path) -> _Signature:
    stat = path.stat()
    return stat.st_size, stat.st_mtime_ns


def _flash_signature(path: Path) -> _Signature:
    header = (path / "header.bin").stat()
    index = (path / "chunks.idx").stat()
    return header.st_mtime_ns, index.st_size, index.st_mtime_ns


class StructureReaderPool:
    """Bounded LRU of handles; a lease serializes operations on one handle."""

    def __init__(self, max_entries: int = 12, idle_ttl_seconds: float = 120.0) -> None:
        if max_entries < 1 or idle_ttl_seconds < 0:
            raise ValueError("Invalid reader pool capacity or idle TTL")
        self.max_entries = max_entries
        self.idle_ttl_seconds = idle_ttl_seconds
        self._lock = threading.Lock()
        self._entries: OrderedDict[_Key, _Entry] = OrderedDict()

    @staticmethod
    def _close_handle(handle: _Closeable | None) -> None:
        if handle is not None:
            try:
                if not handle.closed:
                    handle.close()
            except Exception:
                logger.warning("Could not close an indexed structure reader", exc_info=True)

    def _retire_locked(self, key: _Key, entry: _Entry) -> _Closeable | None:
        if self._entries.get(key) is entry:
            self._entries.pop(key)
        entry.evicted = True
        if entry.refcount == 0:
            handle, entry.handle = entry.handle, None
            return handle
        return None

    def _reserve(self, key: _Key) -> _Entry:
        retired: list[_Closeable | None] = []
        with self._lock:
            now = time.monotonic()
            for idle_key, idle_entry in tuple(self._entries.items()):
                if idle_entry.refcount == 0 and now - idle_entry.last_used >= self.idle_ttl_seconds:
                    retired.append(self._retire_locked(idle_key, idle_entry))
            if (entry := self._entries.get(key)) is None:
                entry = self._entries[key] = _Entry()
            self._entries.move_to_end(key)
            entry.refcount += 1
            while len(self._entries) > self.max_entries:
                lru_key = next(iter(self._entries))
                retired.append(self._retire_locked(lru_key, self._entries[lru_key]))
        for handle in retired:
            self._close_handle(handle)
        return entry

    def _release(self, key: _Key, entry: _Entry) -> None:
        handle = None
        with self._lock:
            entry.refcount -= 1
            entry.last_used = time.monotonic()
            if entry.evicted and entry.refcount == 0:
                handle, entry.handle = entry.handle, None
            elif not entry.evicted:
                self._entries.move_to_end(key)
        self._close_handle(handle)

    @contextmanager
    def _acquire(
        self,
        key: _Key,
        opener: Callable[[], _ReaderT],
        stat_signature: Callable[[Path], _Signature],
        refresh: Callable[[_ReaderT], None] | None = None,
    ) -> Iterator[_ReaderT]:
        _, path, _ = key
        while True:
            entry = self._reserve(key)
            try:
                with entry.lock:
                    try:
                        if entry.evicted:
                            continue
                        if entry.handle is None:
                            # Try the opener even when a signature file is missing:
                            # its exception can identify an unavailable package or
                            # an unsupported SQLite source more precisely than stat.
                            try:
                                signature = stat_signature(path)
                            except OSError:
                                signature = None
                            entry.handle = opener()
                            handle = cast(_ReaderT, entry.handle)
                            if refresh is not None:
                                refresh(handle)
                            entry.signature = signature if signature is not None else stat_signature(path)
                        else:
                            handle = cast(_ReaderT, entry.handle)
                            if handle.closed:
                                with self._lock:
                                    self._retire_locked(key, entry)
                                continue
                            current_sig = stat_signature(path)
                            if refresh is not None:
                                # Preserve the open handle (and its C++ LRU chunk cache) across
                                # append-only updates when header metadata is unchanged and the
                                # index has not shrunk; reopen only on replacement/truncation/error.
                                prev_sig = entry.signature
                                can_refresh_in_place = (
                                    prev_sig is not None
                                    and len(prev_sig) >= 2
                                    and len(current_sig) >= 2
                                    and current_sig[0] == prev_sig[0]
                                    and current_sig[1] >= prev_sig[1]
                                )
                                if not can_refresh_in_place:
                                    with self._lock:
                                        self._retire_locked(key, entry)
                                    continue
                                if current_sig != prev_sig:
                                    try:
                                        refresh(handle)
                                    except Exception:
                                        with self._lock:
                                            self._retire_locked(key, entry)
                                        continue
                                    entry.signature = stat_signature(path)
                            elif current_sig != entry.signature:
                                with self._lock:
                                    self._retire_locked(key, entry)
                                continue
                    except BaseException:
                        with self._lock:
                            self._retire_locked(key, entry)
                        raise
                    yield handle
                    return
            finally:
                self._release(key, entry)

    def acquire_traj(self, path: str | Path) -> AbstractContextManager[UlmTrajectoryHandle]:
        path = Path(path).absolute()
        return self._acquire(("traj", path, ()), lambda: UlmTrajectoryHandle(path), _native_signature)

    @contextmanager
    def acquire_db(self, path: str | Path) -> Iterator[SqliteDbHandle | None]:
        path = Path(path).absolute()
        lease = self._acquire(("db", path, ()), lambda: SqliteDbHandle(path), _native_signature)
        with ExitStack() as stack:
            try:
                handle = stack.enter_context(lease)
            except _UnsupportedSQLite:
                handle = None
            except sqlite3.DatabaseError as exc:
                if exc.sqlite_errorcode != sqlite3.SQLITE_NOTADB:
                    raise
                handle = None
            yield handle

    def acquire_flashtraj(
        self, path: str | Path, *, num_threads: int, cache_chunks: int, cache_max_bytes: int,
    ) -> AbstractContextManager[FlashtrajHandle]:
        path = Path(path).absolute()
        options = (num_threads, cache_chunks, cache_max_bytes)
        return self._acquire(
            ("flashtraj", path, options),
            lambda: FlashtrajHandle(
                path, num_threads=num_threads, cache_chunks=cache_chunks, cache_max_bytes=cache_max_bytes,
            ),
            _flash_signature,
            FlashtrajHandle.refresh,
        )

    def close_all(self) -> None:
        with self._lock:
            retired = [self._retire_locked(key, entry) for key, entry in tuple(self._entries.items())]
        for handle in retired:
            self._close_handle(handle)

    clear = close_all


READER_POOL = StructureReaderPool()
atexit.register(READER_POOL.close_all)

acquire_traj = READER_POOL.acquire_traj
acquire_db = READER_POOL.acquire_db
acquire_flashtraj = READER_POOL.acquire_flashtraj
close_all = READER_POOL.close_all
clear = READER_POOL.clear
