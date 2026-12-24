use std::fs::File;
use std::io::Read;
use std::path::Path;

pub const FLASHTRAJ_HEADER_MAGIC: &[u8; 8] = b"FTRAJ001";

pub const IMAGE_EXTENSIONS: &[&str] = &[
    ".png", ".apng", ".jpg", ".jpeg", ".jfif", ".gif", ".svg", ".webp", ".avif", ".bmp", ".tif",
    ".tiff", ".ico",
];

pub const TIFF_EXTENSIONS: &[&str] = &[".tif", ".tiff"];

pub const VASP_STRUCTURE_TOKENS: &[&str] = &["POSCAR", "CONTCAR", "XDATCAR", "OUTCAR"];

pub const STRUCTURE_EXTENSIONS: &[&str] = &[
    ".xyz", ".extxyz", ".traj", ".cif", ".pdb", ".mol", ".sdf", ".xsd", ".xtd", ".vasp", ".arc",
    ".gen", ".db", ".ftraj", ".xsf", ".cube", ".cub", ".data", ".lammps", ".dump", ".gjf", ".com",
    ".pwi",
];

pub const STRUCTURE_FILENAMES: &[&str] = &["CHGCAR", "LOCPOT", "ELFCAR", "AECCAR0", "AECCAR1", "AECCAR2"];

pub const TEXT_EXTENSIONS: &[&str] = &[
    ".txt", ".log", ".out", ".err", ".md", ".py", ".sh", ".bash", ".zsh", ".json", ".yaml",
    ".yml", ".toml", ".ini", ".cfg", ".conf", ".xml", ".html", ".css", ".js", ".ts", ".tsx",
    ".jsx", ".rs", ".c", ".cc", ".cpp", ".h", ".hpp", ".f", ".f90", ".f95", ".csv", ".tsv",
    ".dat", ".in", ".inp", ".inc", ".sub", ".pbs", ".slurm", ".gjf", ".com", ".mol", ".mol2",
];

pub const TEXT_FILENAMES: &[&str] = &[
    "INCAR", "KPOINTS", "POSCAR", "CONTCAR", "POTCAR", "OSZICAR", "OUTCAR", "PROCAR",
    "DOSCAR", "EIGENVAL", "XDATCAR", "CHG", "CHGCAR", "LOCPOT", "ELFCAR",
    "Makefile", "README", "LICENSE", "Dockerfile",
];

pub fn lower_name(name: &str) -> String {
    name.trim().to_ascii_lowercase()
}

pub fn file_extension(name: &str) -> String {
    let lower = lower_name(name);
    if let Some(dot) = lower.rfind('.') {
        if dot > 0 {
            return lower[dot..].to_string();
        }
    }
    String::new()
}

pub fn is_image_name(name: &str) -> bool {
    let ext = file_extension(name);
    IMAGE_EXTENSIONS.contains(&ext.as_str())
}

pub fn is_tiff_name(name: &str) -> bool {
    let ext = file_extension(name);
    TIFF_EXTENSIONS.contains(&ext.as_str())
}

/// Exact parity with chemssh AGENTS.md & `file_types.py`:
/// case-insensitive substring match for `POSCAR`, `CONTCAR`, `XDATCAR`, `OUTCAR`.
pub fn matches_vasp_structure_token(name: &str) -> bool {
    let upper = name.trim().to_ascii_uppercase();
    VASP_STRUCTURE_TOKENS.iter().any(|tok| upper.contains(tok))
}

pub fn is_vasp_xml_name(name: &str) -> bool {
    let lower = lower_name(name);
    lower == "vasprun.xml" || lower == "vasp.xml"
}

const VASP_GRID_TOKENS: &[&str] = &[
    "CHGCAR", "CHGDIFF", "CHG_DIFF", "CHG-DIFF", "DIFFCHG", "PARCHG", "AECCAR", "ELFCAR", "LOCPOT",
];

pub fn grid_format(name: &str) -> Option<&'static str> {
    let lower = lower_name(name);
    if lower.ends_with(".cube") || lower.ends_with(".cub") {
        return Some("cube");
    }
    let upper = name.trim().to_ascii_uppercase();
    if upper.contains("ELFCAR") {
        return Some("vasp-elf");
    }
    if upper.contains("LOCPOT") {
        return Some("vasp-potential");
    }
    if upper == "CHG"
        || upper.starts_with("CHG.")
        || VASP_GRID_TOKENS.iter().any(|tok| upper.contains(tok))
    {
        return Some("vasp-density");
    }
    None
}

pub fn is_flashtraj_dir(path: &Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    let header = path.join("header.bin");
    let chunks_idx = path.join("chunks.idx");
    if !header.is_file() || !chunks_idx.is_file() {
        return false;
    }
    let Ok(mut f) = File::open(header) else {
        return false;
    };
    let mut magic = [0u8; 8];
    f.read_exact(&mut magic).is_ok() && &magic == FLASHTRAJ_HEADER_MAGIC
}

pub fn is_structure_name(name: &str) -> bool {
    if is_image_name(name) {
        return false;
    }
    if matches_vasp_structure_token(name) || is_vasp_xml_name(name) || grid_format(name).is_some() {
        return true;
    }
    let upper = name.trim().to_ascii_uppercase();
    if STRUCTURE_FILENAMES.contains(&upper.as_str()) {
        return true;
    }
    let ext = file_extension(name);
    STRUCTURE_EXTENSIONS.contains(&ext.as_str())
}

pub fn is_text_name(name: &str) -> bool {
    if is_image_name(name) {
        return false;
    }
    let trimmed = name.trim();
    if TEXT_FILENAMES
        .iter()
        .any(|f| f.eq_ignore_ascii_case(trimmed))
    {
        return true;
    }
    let ext = file_extension(name);
    TEXT_EXTENSIONS.contains(&ext.as_str())
}

pub fn image_content_type(name: &str) -> &'static str {
    match file_extension(name).as_str() {
        ".png" => "image/png",
        ".apng" => "image/apng",
        ".jpg" | ".jpeg" | ".jfif" => "image/jpeg",
        ".gif" => "image/gif",
        ".svg" => "image/svg+xml",
        ".webp" => "image/webp",
        ".avif" => "image/avif",
        ".bmp" => "image/bmp",
        ".tif" | ".tiff" => "image/tiff",
        ".ico" => "image/x-icon",
        _ => "application/octet-stream",
    }
}

pub fn detect_structure_kind(name: &str) -> Option<&'static str> {
    if is_vasp_xml_name(name) {
        return Some("vasp-xml");
    }
    if let Some(g) = grid_format(name) {
        return Some(g);
    }
    let upper = name.trim().to_ascii_uppercase();
    if upper.contains("OUTCAR") {
        return Some("vasp-out");
    }
    if upper.contains("XDATCAR") {
        return Some("vasp-xdatcar");
    }
    if upper.contains("POSCAR") || upper.contains("CONTCAR") {
        return Some("vasp");
    }
    match file_extension(name).as_str() {
        ".xyz" | ".extxyz" => Some("extxyz"),
        ".traj" => Some("ase-traj"),
        ".cif" => Some("cif"),
        ".pdb" => Some("pdb"),
        ".mol" => Some("mol"),
        ".sdf" => Some("sdf"),
        ".xsd" => Some("xsd"),
        ".xtd" => Some("xtd"),
        ".vasp" => Some("vasp"),
        ".arc" => Some("dmol-arc"),
        ".gen" => Some("gen"),
        ".db" => Some("ase-db"),
        ".ftraj" => Some("flashtraj"),
        ".xsf" => Some("xsf"),
        ".data" | ".lammps" => Some("lammps-data"),
        ".dump" => Some("lammps-dump"),
        ".gjf" | ".com" => Some("gaussian-in"),
        ".pwi" => Some("espresso-in"),
        _ => None,
    }
}
