from __future__ import annotations

from pathlib import Path
from typing import Optional


IMAGE_EXTENSIONS = {
    ".png": "png",
    ".apng": "apng",
    ".jpg": "jpeg",
    ".jpeg": "jpeg",
    ".jfif": "jpeg",
    ".gif": "gif",
    ".webp": "webp",
    ".avif": "avif",
    ".bmp": "bmp",
    ".ico": "ico",
    ".svg": "svg",
    ".tif": "tiff",
    ".tiff": "tiff",
}

STRUCTURE_EXTENSIONS = {
    ".xyz": "xyz",
    ".pdb": "pdb",
    ".mol": "mol",
    ".sdf": "sdf",
    ".cif": "cif",
    ".traj": "traj",
    ".extxyz": "extxyz",
    ".vasp": "vasp",
    ".xsf": "xsf",
    ".xsd": "xsd",
    ".xtd": "xtd",
    ".arc": "dmol-arc",
    ".cube": "cube",
    ".cub": "cube",
    ".gen": "gen",
    ".db": "db",
    ".lammps": "lammps-data",
    ".dump": "lammps-dump-text",
    ".gjf": "gaussian-in",
    ".com": "gaussian-in",
    ".pwi": "espresso-in",
}

TEXT_EXTENSIONS = {
    ".txt",
    ".log",
    ".out",
    ".in",
    ".inp",
    ".sh",
    ".py",
    ".json",
    ".yaml",
    ".yml",
    ".md",
    ".dat",
    ".csv",
    ".err",
    ".xml",
    ".fdf",
}

TEXT_NAMES = {
    "INCAR",
    "KPOINTS",
    "OSZICAR",
    "POTCAR",
}

ASE_STRUCTURE_NAMES: dict[str, Optional[str]] = {
    "vasp.xml": "vasp-xml",
    "vasprun.xml": "vasp-xml",
}

VASP_STRUCTURE_NAME_TOKENS = ("POSCAR", "CONTCAR", "XDATCAR", "OUTCAR")
VASP_GRID_NAMES = ("CHGCAR", "CHGDIFF", "CHG_DIFF", "CHG-DIFF", "DIFFCHG", "PARCHG", "AECCAR", "ELFCAR", "LOCPOT")


def grid_format(path: Path) -> str | None:
    if path.suffix.lower() in (".cube", ".cub"):
        return "cube"
    upper = path.name.upper()
    if "ELFCAR" in upper:
        return "vasp-elf"
    if "LOCPOT" in upper:
        return "vasp-potential"
    if upper == "CHG" or upper.startswith("CHG.") or any(token in upper for token in VASP_GRID_NAMES):
        return "vasp-density"
    return None


def is_forced_structure_name(path: Path) -> bool:
    name = path.name.upper()
    return any(token in name for token in VASP_STRUCTURE_NAME_TOKENS)


FLASHTRAJ_HEADER_MAGIC = b"FTRAJ001"


def is_flashtraj_dir(path: Path) -> bool:
    header = path / "header.bin"
    try:
        if not path.is_dir() or not header.is_file() or not (path / "chunks.idx").is_file():
            return False
        with header.open("rb") as handle:
            return handle.read(len(FLASHTRAJ_HEADER_MAGIC)) == FLASHTRAJ_HEADER_MAGIC
    except OSError:
        return False


def detect_preview(path: Path, *, is_dir: bool = False) -> tuple[str, Optional[str]]:
    if is_dir:
        if path.suffix.lower() == ".ftraj" and is_flashtraj_dir(path):
            return "structure", "flashtraj"
        return "directory", None

    suffix = path.suffix.lower()
    lower_name = path.name.lower()
    if suffix in IMAGE_EXTENSIONS and not (suffix == ".xml" and is_forced_structure_name(path)):
        return "image", IMAGE_EXTENSIONS[suffix]

    if lower_name in ASE_STRUCTURE_NAMES:
        return "structure", ASE_STRUCTURE_NAMES[lower_name]

    if is_forced_structure_name(path):
        return "structure", None

    grid = grid_format(path)
    if grid:
        return ("structure" if grid == "cube" else "file"), grid

    if suffix in TEXT_EXTENSIONS or path.name.upper() in TEXT_NAMES:
        return "text", None

    if suffix in STRUCTURE_EXTENSIONS:
        return "structure", STRUCTURE_EXTENSIONS[suffix]
    return "file", None
