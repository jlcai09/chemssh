from __future__ import annotations

import json
import math
import re
import struct
from pathlib import Path
from typing import TextIO

import numpy as np
from ase.data import atomic_numbers, chemical_symbols
from ase.units import Bohr

from backend.app.core.errors import AppError
from backend.app.services.file_types import grid_format
from backend.app.services.structure_service import _parse_outcar_potcar_symbol
from backend.app.services.structure_types import StructureCancellationToken


NUMBER = r"[+-]?(?:\d+\.?\d*|\.\d+)(?:[EeDd][+-]?\d+)?"
MODE = re.compile(rf"^\s*(\d+)\s+f(/i)?\s*=\s*({NUMBER})\s*THz.*?({NUMBER})\s*cm-1.*?({NUMBER})\s*meV")
MAX_LINE = 1024 * 1024
MAX_VECTOR_ROWS = 300_000
MAX_EDGE = 112


def _number(value: str) -> float:
    result = float(value.replace('D', 'E').replace('d', 'e'))
    if not math.isfinite(result):
        raise ValueError
    return result


def _lines(handle: TextIO, token: StructureCancellationToken):
    count = 0
    while line := handle.readline(MAX_LINE + 1):
        if len(line) > MAX_LINE:
            raise ValueError
        if count % 1024 == 0:
            token.check()
        count += 1
        yield line


def _symbol(label: str) -> str:
    name = label.split('_')[0]
    return name if name in atomic_numbers else 'X'


def _frequencies(lines, max_atoms: int) -> dict:
    species = []
    potentials = []
    symbols = []
    count = None
    cell = None
    modes = {}
    positions = []
    vectors = []
    current = None
    reading = False
    total_rows = 0

    def finish_mode():
        if current and vectors and (count is None or len(vectors) == count):
            current['vectors'] = vectors
            current['positions'] = positions

    for line in lines:
        if 'POTCAR:' in line:
            potentials.append(_parse_outcar_potcar_symbol(line) or 'X')
        elif 'VRHFIN' in line and '=' in line:
            species.append(_symbol(line.split('=', 1)[1].split(':')[0].strip()))
        elif 'ions per type' in line and '=' in line:
            counts = [int(value) for value in line.split('=')[1].split()]
            count = sum(counts)
            if min(counts) < 0 or count > max_atoms:
                raise AppError('STRUCTURE_TOO_MANY_ATOMS', f'Structure has {count} atoms; limit is {max_atoms}', 413)
            names = species if len(species) >= len(counts) else potentials
            if len(names) >= len(counts):
                symbols = [name for name, size in zip(names[-len(counts):], counts) for _ in range(size)]
        elif 'NIONS' in line and (match := re.search(r'NIONS\s*=\s*(\d+)', line)):
            count = int(match[1])
            if count > max_atoms:
                raise AppError('STRUCTURE_TOO_MANY_ATOMS', f'Structure has {count} atoms; limit is {max_atoms}', 413)
        elif 'direct lattice vectors' in line:
            rows = [next(lines, '').split()[:3] for _ in range(3)]
            if all(len(row) == 3 for row in rows):
                cell = [[_number(value) for value in row] for row in rows]
        elif 'THz' in line and (match := MODE.match(line)):
            finish_mode()
            index = int(match[1])
            if index == 1:
                modes.clear()
            if index > 30000 or len(modes) > 30000:
                raise AppError('TOO_MANY_MODES', 'Too many vibrational modes for preview', 413)
            current = {'index': index, 'imaginary': bool(match[2]), 'thz': _number(match[3]),
                       'cm': _number(match[4]), 'mev': _number(match[5])}
            modes[index] = current
            positions, vectors = [], []
            reading = False
        elif current and 'dx' in line and 'dz' in line:
            reading = True
        elif reading:
            columns = line.split()
            if len(columns) != 6:
                reading = False
                continue
            try:
                values = [_number(value) for value in columns]
            except ValueError:
                reading = False
                continue
            total_rows += 1
            if total_rows > MAX_VECTOR_ROWS or len(vectors) >= max_atoms:
                raise AppError('TOO_MANY_VECTORS', 'Vibrational eigenvector data exceeds preview limit', 413)
            positions.append(values[:3])
            vectors.append(values[3:])
            if len(vectors) == count:
                reading = False
    finish_mode()
    return {'modes': list(modes.values()), 'symbols': symbols, 'cell': cell}


def _triple(line: str) -> list[float]:
    values = line.split()[:3]
    if len(values) != 3:
        raise ValueError
    return [_number(value) for value in values]


def _vasp_header(lines, max_atoms: int):
    comment = next(lines).split()
    scale = np.array([_number(value) for value in next(lines).split()])
    cell = np.array([_triple(next(lines)) for _ in range(3)])
    if scale.size == 1 and scale[0] < 0:
        scale = np.cbrt(-scale / abs(np.linalg.det(cell)))
    if scale.size not in (1, 3) or min(scale) <= 0:
        raise ValueError
    cell *= scale
    labels = next(lines).split()
    if labels[0].isdigit():
        counts = labels
        labels = comment if len(comment) == len(counts) else ['X'] * len(counts)
    else:
        counts = next(lines).split()
    counts = [int(value) for value in counts]
    if len(counts) != len(labels) or min(counts) < 0 or not 0 < sum(counts) <= max_atoms:
        raise ValueError
    symbols = [_symbol(label) for label, count in zip(labels, counts) for _ in range(count)]
    mode = next(lines).strip().lower()
    if mode.startswith('s'):
        mode = next(lines).strip().lower()
    positions = np.array([_triple(next(lines)) for _ in symbols])
    if mode.startswith(('c', 'k')):
        cartesian_scale = np.full(3, scale[0]) if scale.size == 1 else scale
        positions = np.linalg.solve(cell.T, (positions * cartesian_scale).T).T
    elif not mode.startswith('d'):
        raise ValueError
    positions = (positions % 1) @ cell
    shape = [int(value) for value in next(line for line in lines if line.strip()).split()]
    return symbols, positions, cell, shape, np.zeros(3)


def _cube_header(lines, max_atoms: int):
    next(lines)
    next(lines)
    header = next(lines).split()
    count = int(header[0])
    if abs(count) > max_atoms or (len(header) > 4 and int(header[4]) != 1):
        raise ValueError
    axes = [next(lines).split() for _ in range(3)]
    sizes = [int(axis[0]) for axis in axes]
    if min(sizes) < 0 < max(sizes):
        raise ValueError
    scale = 1.0 if sizes[0] < 0 else Bohr
    shape = [abs(size) for size in sizes]
    origin = np.array(_triple(' '.join(header[1:]))) * scale
    cell = np.array([_triple(' '.join(axis[1:])) for axis in axes]) * scale * (np.array(shape)[:, None] - 1)
    symbols, positions = [], []
    for _ in range(abs(count)):
        atom = next(lines).split()
        number = int(atom[0])
        symbols.append(chemical_symbols[number] if 0 <= number < len(chemical_symbols) else 'X')
        positions.append(_triple(' '.join(atom[2:])))
    if count < 0 and int(next(lines).split()[0]) != 1:
        raise AppError('MULTIPLE_CUBE_FIELDS', 'Export a single orbital per Cube file for preview', 422)
    return symbols, np.array(positions).reshape(-1, 3) * scale, cell, shape, origin


def _sample_grid(lines, shape: list[int], periodic: bool):
    if len(shape) != 3 or min(shape) < 2:
        raise ValueError
    if math.prod(shape) > 128_000_000 or max(shape) > 65536:
        raise AppError('GRID_TOO_LARGE', 'Grid exceeds preview limits', 413)
    indices = [np.linspace(0, size - 1, min(size, MAX_EDGE)).round().astype(int) for size in shape]
    coordinates = [axis / (size if periodic else size - 1) for axis, size in zip(indices, shape)]
    if periodic:
        coordinates = [np.append(axis, 1.0) for axis in coordinates]
    strides = [1, shape[0], shape[0] * shape[1]] if periodic else [shape[1] * shape[2], shape[2], 1]
    offsets = (indices[0][:, None, None] * strides[0] + indices[1][None, :, None] * strides[1]
               + indices[2][None, None, :] * strides[2])
    flat = offsets.ravel(order='F' if periodic else 'C')
    sampled = np.empty(flat.size, dtype='<f4')
    start = 0
    total = math.prod(shape)
    while start < total:
        buffer = []
        length = 0
        while length < 65536 and start + length < total:
            parts = next(lines).split()
            if not parts:
                continue
            remaining = total - start - length
            parts = parts[:remaining]
            length += len(parts)
            buffer.extend(parts)
        values = np.asarray([value.replace('D', 'E').replace('d', 'e') for value in buffer], dtype=np.float64)
        if not np.isfinite(values).all():
            raise ValueError
        first, last = np.searchsorted(flat, [start, start + length])
        sampled[first:last] = values[flat[first:last] - start]
        start += length
    order = 'F' if periodic else 'C'
    grid = sampled.reshape(offsets.shape, order=order)
    if periodic:
        grid = np.pad(grid, ((0, 1),) * 3, mode='wrap')
    return grid, [axis.tolist() for axis in coordinates]


def _volume(lines, fmt: str, max_atoms: int) -> bytes:
    periodic = fmt != 'cube'
    header = _vasp_header if periodic else _cube_header
    symbols, positions, cell, shape, origin = header(lines, max_atoms)
    volume = abs(np.linalg.det(cell))
    if not math.isfinite(volume) or volume < 1e-12:
        raise ValueError
    grid, axes = _sample_grid(lines, shape, periodic)
    if fmt == 'vasp-density':
        grid /= volume
    if not np.isfinite(grid).all():
        raise ValueError
    metadata = {'format': fmt, 'periodic': periodic, 'source_shape': shape, 'shape': list(grid.shape), 'axes': axes, 'origin': origin.tolist(),
                'cell': cell.tolist(), 'symbols': symbols, 'positions': positions.tolist(),
                'min': float(grid.min()), 'max': float(grid.max())}
    encoded = json.dumps(metadata, allow_nan=False).encode('utf-8')
    return struct.pack('<I', len(encoded)) + encoded + grid.astype('<f4', copy=False).tobytes(order='C')


def read_scientific(path: Path, kind: str, max_atoms: int, token: StructureCancellationToken):
    try:
        with path.open(encoding='utf-8', errors='replace') as handle:
            lines = _lines(handle, token)
            if kind == 'frequencies':
                return _frequencies(lines, max_atoms)
            fmt = grid_format(path)
            if not fmt:
                raise AppError('UNKNOWN_GRID', 'Expected a VASP grid or Cube file', 415)
            return _volume(lines, fmt, max_atoms)
    except (ValueError, IndexError, OverflowError, StopIteration, np.linalg.LinAlgError) as error:
        raise AppError('INVALID_SCIENTIFIC_DATA', 'Invalid or incomplete scientific data', 422) from error
    except OSError as error:
        raise AppError('FILE_READ_FAILED', 'Cannot read preview file', 400) from error
