use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use strucio_core::{
    cartesian_to_fractional, detect_format, fractional_to_cartesian, is_nonzero_cell,
    symbol_for_number, AnyReader, CancelToken, FormatKind, Frame, FrameBatchF32, Volume,
};
use strucio_wire::{encode_cwb1, encode_cwb1_variable, Cwb1Meta, PositionCodec};

use crate::config::Settings;
use crate::error::{AppError, AppResult};
use crate::file_types::{detect_structure_kind, grid_format, is_flashtraj_dir};
use crate::security::WorkspaceSecurity;
use crate::services::flashtraj::FlashTrajReader;

pub enum StructureReader {
    Strucio(AnyReader),
    FlashTraj(FlashTrajReader),
}

impl StructureReader {
    pub fn format(&self) -> FormatKind {
        match self {
            Self::Strucio(r) => r.format(),
            Self::FlashTraj(r) => r.format(),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Strucio(r) => r.len(),
            Self::FlashTraj(r) => r.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn report(&self) -> Option<&strucio_core::ScanReport> {
        match self {
            Self::Strucio(r) => r.report(),
            Self::FlashTraj(r) => r.report(),
        }
    }

    pub fn volume(&self) -> Option<&Volume> {
        match self {
            Self::Strucio(r) => r.volume(),
            Self::FlashTraj(_) => None,
        }
    }

    pub fn read_batch_f32(&self, indices: &[usize]) -> AppResult<Option<FrameBatchF32>> {
        match self {
            Self::Strucio(r) => Ok(r.read_batch_f32(indices)?),
            Self::FlashTraj(r) => Ok(Some(r.read_batch_f32(indices)?)),
        }
    }

    pub fn read_frame(&self, idx: usize) -> AppResult<Frame> {
        match self {
            Self::Strucio(r) => Ok(r.read_frame(idx)?),
            Self::FlashTraj(r) => r.read_frame(idx),
        }
    }

    pub fn energies(&self) -> AppResult<Vec<Option<f64>>> {
        match self {
            Self::Strucio(r) => Ok(r.energies()?),
            Self::FlashTraj(r) => Ok(r.energies()),
        }
    }

    pub fn fmax_all(&self, compute_missing: bool, cancel: Option<&CancelToken>) -> AppResult<Vec<Option<f64>>> {
        match self {
            Self::Strucio(r) => Ok(r.fmax_all(compute_missing, cancel)?),
            Self::FlashTraj(r) => Ok(r.fmax_all()),
        }
    }

    pub fn preferred_chunk_frames(&self, default_chunk: usize) -> usize {
        match self {
            Self::Strucio(_) => default_chunk,
            Self::FlashTraj(r) => {
                let upper = r.chunk_frames.min(default_chunk).max(1);
                let min_div = upper.min(8);
                (min_div..=upper)
                    .rev()
                    .find(|d| r.chunk_frames % d == 0)
                    .unwrap_or(upper)
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AseFrameDto {
    pub frame_index: usize,
    pub positions: Vec<[f64; 3]>,
    pub cell: [[f64; 3]; 3],
    pub pbc: [bool; 3],
    pub tags: Vec<i32>,
    pub fixed_indices: Vec<usize>,
    pub energy: Option<f64>,
    pub fmax: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbols: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub numbers: Option<Vec<i32>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AsePreviewResponse {
    pub path: String,
    pub name: String,
    pub format: Option<String>,
    pub transport: &'static str,
    pub is_trajectory: bool,
    pub n_frames: usize,
    pub n_atoms: usize,
    pub initial_frame_index: usize,
    pub topology_stable: bool,
    pub size_limit_overridden: bool,
    pub frame: AseFrameDto,
    pub file_incomplete: bool,
    pub scan_completed: bool,
    pub warnings: Vec<String>,
    pub has_global_metrics: bool,
    pub preferred_chunk_frames: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AseMetricsPointSeries {
    pub indices: Vec<usize>,
    pub values: Vec<f64>,
    pub min_frame: Option<usize>,
    pub min_value: Option<f64>,
    pub max_frame: Option<usize>,
    pub max_value: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AseMetricsResponse {
    pub path: String,
    pub format: Option<String>,
    pub n_frames: usize,
    pub available: bool,
    pub sampled: bool,
    pub energy: Option<AseMetricsPointSeries>,
    pub fmax: Option<AseMetricsPointSeries>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AseFrameChunkResponse {
    pub start: usize,
    pub count: usize,
    pub frames: Vec<AseFrameDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AseFragmentRequest {
    pub path: String,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub frame_index: usize,
    #[serde(default = "default_bond_scale")]
    pub bond_scale: f64,
    #[serde(default)]
    pub seed_atoms: Vec<usize>,
    #[serde(default = "default_fragment_mode")]
    pub mode: String,
    #[serde(default = "default_true")]
    pub use_pbc: bool,
    #[serde(default)]
    pub radius: Option<f64>,
    #[serde(default = "default_true")]
    pub expand_fragments: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AseFragmentResponse {
    pub frame_index: usize,
    pub mode: String,
    pub atom_indices: Vec<usize>,
    pub fragment_count: usize,
    pub formulas: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrapped_positions: Option<Vec<[f64; 3]>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DynamicDisplayRule {
    pub id: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(rename = "type")]
    pub rule_type: String,
    #[serde(default = "default_hidden")]
    pub style: String,
    #[serde(default)]
    pub formulas: Vec<String>,
    #[serde(default = "default_elements_anchor")]
    pub anchor_type: String,
    #[serde(default)]
    pub anchor_atoms: Vec<usize>,
    #[serde(default)]
    pub anchor_elements: Vec<String>,
    #[serde(default = "default_radius")]
    pub radius: f64,
    #[serde(default)]
    pub outside: bool,
    #[serde(default = "default_true")]
    pub expand_fragments: bool,
    #[serde(default)]
    pub elements: Vec<String>,
    #[serde(default = "default_ne")]
    pub operator: String,
    #[serde(default = "default_coord_count")]
    pub count: usize,
    #[serde(default = "default_z")]
    pub axis: String,
    #[serde(default)]
    pub min_val: Option<f64>,
    #[serde(default)]
    pub max_val: Option<f64>,
    #[serde(default)]
    pub fractional: bool,
    #[serde(default = "default_max_fraction")]
    pub max_fraction: f64,
    #[serde(default)]
    pub invert: bool,
    #[serde(default)]
    pub fixed_only: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AseDynamicDisplayRequest {
    pub path: String,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub frame_index: usize,
    #[serde(default = "default_bond_scale")]
    pub bond_scale: f64,
    #[serde(default = "default_true")]
    pub use_pbc: bool,
    #[serde(default = "default_stick")]
    pub default_style: String,
    #[serde(default)]
    pub rules: Vec<DynamicDisplayRule>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AseDynamicDisplayResponse {
    pub frame_index: usize,
    pub atom_modes: Vec<u8>,
    pub rule_match_counts: BTreeMap<String, usize>,
    pub available_formulas: Vec<String>,
}

fn default_bond_scale() -> f64 {
    1.25
}
fn default_fragment_mode() -> String {
    "connected".to_string()
}
fn default_true() -> bool {
    true
}
fn default_hidden() -> String {
    "hidden".to_string()
}
fn default_stick() -> String {
    "stick".to_string()
}
fn default_elements_anchor() -> String {
    "elements".to_string()
}
fn default_radius() -> f64 {
    3.5
}
fn default_ne() -> String {
    "ne".to_string()
}
fn default_coord_count() -> usize {
    2
}
fn default_z() -> String {
    "z".to_string()
}
fn default_max_fraction() -> f64 {
    0.05
}

fn parse_format_hint(raw: Option<&str>) -> Option<FormatKind> {
    let s = raw?.trim().to_ascii_lowercase();
    match s.as_str() {
        "" => None,
        "xyz" | "extxyz" => Some(FormatKind::ExtXyz),
        "traj" | "ase-traj" | "asetraj" => Some(FormatKind::AseTraj),
        "vasp" | "poscar" | "contcar" => Some(FormatKind::Poscar),
        "vasp-xdatcar" | "xdatcar" => Some(FormatKind::Xdatcar),
        "vasp-out" | "outcar" => Some(FormatKind::Outcar),
        "vasp-xml" | "vasprun" | "vasprun.xml" => Some(FormatKind::VasprunXml),
        "cif" => Some(FormatKind::Cif),
        "pdb" => Some(FormatKind::Pdb),
        "xsd" => Some(FormatKind::Xsd),
        "db" | "ase-db" => Some(FormatKind::AseDb),
        "xsf" => Some(FormatKind::Xsf),
        "cube" | "cub" => Some(FormatKind::Cube),
        "chgcar" | "locpot" | "elfcar" | "vasp-density" | "vasp-elf" | "vasp-potential" => {
            Some(FormatKind::Chgcar)
        }
        "lammps-dump" | "lammps-dump-text" | "dump" => Some(FormatKind::LammpsDump),
        "lammps-data" | "data" => Some(FormatKind::LammpsData),
        "arc" | "dmol-arc" => Some(FormatKind::DmolArc),
        "flashtraj" => Some(FormatKind::FlashTraj),
        _ => None,
    }
}

fn round_digits(v: f64, digits: usize) -> f64 {
    if !v.is_finite() {
        return v;
    }
    let factor = 10f64.powi(digits as i32);
    (v * factor).round() / factor
}

fn format_display_name(fmt: FormatKind) -> &'static str {
    match fmt {
        FormatKind::ExtXyz | FormatKind::Xyz => "extxyz",
        FormatKind::AseTraj => "ase-traj",
        FormatKind::Poscar => "vasp",
        FormatKind::Xdatcar => "vasp-xdatcar",
        FormatKind::Outcar => "vasp-out",
        FormatKind::VasprunXml => "vasp-xml",
        FormatKind::Cif => "cif",
        FormatKind::Pdb => "pdb",
        FormatKind::Xsd => "xsd",
        FormatKind::AseDb => "ase-db",
        FormatKind::Xsf => "xsf",
        FormatKind::Cube => "cube",
        FormatKind::Chgcar => "chgcar",
        FormatKind::LammpsDump => "lammps-dump",
        FormatKind::LammpsData => "lammps-data",
        FormatKind::DmolArc => "dmol-arc",
        FormatKind::FlashTraj => "flashtraj",
    }
}

fn frame_to_dto(frame: &Frame, index: usize, include_species: bool, digits: usize) -> AseFrameDto {
    let n = frame.n_atoms();
    let mut positions = Vec::with_capacity(n);
    for i in 0..n {
        positions.push([
            round_digits(frame.positions[i * 3], digits),
            round_digits(frame.positions[i * 3 + 1], digits),
            round_digits(frame.positions[i * 3 + 2], digits),
        ]);
    }
    let cell = match frame.cell {
        Some(c) => [
            [
                round_digits(c[0], digits),
                round_digits(c[1], digits),
                round_digits(c[2], digits),
            ],
            [
                round_digits(c[3], digits),
                round_digits(c[4], digits),
                round_digits(c[5], digits),
            ],
            [
                round_digits(c[6], digits),
                round_digits(c[7], digits),
                round_digits(c[8], digits),
            ],
        ],
        None => [[0.0; 3]; 3],
    };
    let tags = frame
        .tags
        .clone()
        .unwrap_or_else(|| vec![0i32; n]);
    let fixed_indices = frame.fixed_indices();
    let (symbols, numbers) = if include_species {
        let nums: Vec<i32> = frame.numbers.iter().map(|&z| z as i32).collect();
        let syms: Vec<String> = frame
            .numbers
            .iter()
            .map(|&z| symbol_for_number(z).to_string())
            .collect();
        (Some(syms), Some(nums))
    } else {
        (None, None)
    };
    AseFrameDto {
        frame_index: index,
        positions,
        cell,
        pbc: frame.pbc,
        tags,
        fixed_indices,
        energy: frame.energy.filter(|v| v.is_finite()),
        fmax: frame.fmax(true).filter(|v| v.is_finite()),
        symbols,
        numbers,
    }
}

fn check_size_limit(path: &Path, settings: &Settings, force: bool) -> AppResult<bool> {
    if !path.is_file() {
        return Ok(false);
    }
    let max_bytes = settings.viewer.max_file_size_mb.saturating_mul(1024 * 1024);
    let len = fs::metadata(path)?.len();
    if len > max_bytes && !force {
        return Err(AppError::payload_too_large(
            "FILE_TOO_LARGE",
            format!(
                "Structure file ({:.1} MB) exceeds viewer limit ({} MB). Pass force=true to override.",
                len as f64 / (1024.0 * 1024.0),
                settings.viewer.max_file_size_mb
            ),
        ));
    }
    Ok(len > max_bytes && force)
}

const MAX_CACHED_READERS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
struct ReaderCacheKey {
    path: PathBuf,
    format: Option<FormatKind>,
    size: u64,
    mtime_ns: u128,
    extra: (u64, usize, usize),
}

struct ReaderCache {
    order: VecDeque<(ReaderCacheKey, Arc<StructureReader>)>,
}

impl ReaderCache {
    fn new() -> Self {
        Self {
            order: VecDeque::with_capacity(MAX_CACHED_READERS),
        }
    }

    fn get(&mut self, key: &ReaderCacheKey) -> Option<Arc<StructureReader>> {
        let pos = self.order.iter().position(|(k, _)| k == key)?;
        let entry = self.order.remove(pos)?;
        let reader = Arc::clone(&entry.1);
        self.order.push_back(entry);
        Some(reader)
    }

    fn insert(&mut self, key: ReaderCacheKey, reader: Arc<StructureReader>) {
        if let Some(pos) = self.order.iter().position(|(k, _)| k == &key) {
            self.order.remove(pos);
        }
        if self.order.len() >= MAX_CACHED_READERS {
            self.order.pop_front();
        }
        self.order.push_back((key, reader));
    }
}

fn reader_cache() -> &'static Mutex<ReaderCache> {
    static CACHE: OnceLock<Mutex<ReaderCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(ReaderCache::new()))
}

fn file_sig(path: &Path) -> Option<(u64, u128)> {
    let meta = fs::metadata(path).ok()?;
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((meta.len(), mtime_ns))
}

fn ftraj_sidecars_digest(dir: &Path) -> u64 {
    // FNV-1a 64-bit digest over every file FlashTrajReader may open.
    const SIDECARS: &[&str] = &[
        "header.bin",
        "chunks.idx",
        "pos.bin",
        "forces.bin",
        "cell.f32",
        "energy.f64",
        "step.i64",
        "fmax.f32",
    ];
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for name in SIDECARS {
        let sig = file_sig(&dir.join(name));
        let (present, size, mtime) = match sig {
            Some((s, m)) => (1u8, s, m),
            None => (0u8, 0u64, 0u128),
        };
        for b in name.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        for b in [present]
            .into_iter()
            .chain(size.to_le_bytes())
            .chain(mtime.to_le_bytes())
        {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

fn make_reader_cache_key(
    path: &Path,
    format: Option<FormatKind>,
    is_ftraj: bool,
    ftraj_cache_chunks: usize,
    ftraj_cache_max_mb: usize,
) -> Option<ReaderCacheKey> {
    if is_ftraj {
        let (h_size, h_mtime) = file_sig(&path.join("header.bin"))?;
        let sidecars = ftraj_sidecars_digest(path);
        Some(ReaderCacheKey {
            path: path.to_path_buf(),
            format: Some(FormatKind::FlashTraj),
            size: h_size,
            mtime_ns: h_mtime,
            extra: (sidecars, ftraj_cache_chunks, ftraj_cache_max_mb),
        })
    } else {
        let (size, mtime_ns) = file_sig(path)?;
        Some(ReaderCacheKey {
            path: path.to_path_buf(),
            format,
            size,
            mtime_ns,
            extra: (0, 0, 0),
        })
    }
}

pub fn open_reader(
    security: &WorkspaceSecurity,
    settings: &Settings,
    raw_path: &str,
    format_hint: Option<&str>,
    force: bool,
    cancel: Option<&CancelToken>,
) -> AppResult<(std::path::PathBuf, Arc<StructureReader>, bool)> {
    if !settings.viewer.ase.enabled {
        return Err(AppError::forbidden(
            "STRUCTURE_VIEWER_DISABLED",
            "Structure viewer is disabled",
        ));
    }
    let path = security.resolve_path(Some(raw_path))?;
    if !path.exists() {
        return Err(AppError::not_found("FILE_NOT_FOUND", "Structure file not found"));
    }
    if is_flashtraj_dir(&path) {
        let cache_chunks = settings.viewer.ase.flashtraj_cache_chunks;
        let cache_max_mb = settings.viewer.ase.flashtraj_cache_max_mb;
        let key = make_reader_cache_key(
            &path,
            Some(FormatKind::FlashTraj),
            true,
            cache_chunks,
            cache_max_mb,
        );
        if let Some(ref k) = key
            && let Ok(mut guard) = reader_cache().lock()
            && let Some(cached) = guard.get(k)
        {
            return Ok((path, cached, force));
        }
        let reader = Arc::new(StructureReader::FlashTraj(FlashTrajReader::open(
            &path,
            cache_chunks,
            cache_max_mb,
            settings.viewer.ase.flashtraj_num_threads,
        )?));
        if let Some(k) = key
            && let Ok(mut guard) = reader_cache().lock()
        {
            guard.insert(k, Arc::clone(&reader));
        }
        return Ok((path, reader, force));
    }
    if path.is_file()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("ftraj"))
    {
        let mut magic = [0u8; 4];
        let is_zip = std::fs::File::open(&path)
            .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut magic))
            .is_ok()
            && magic == *b"PK\x03\x04";
        let msg = if is_zip {
            "FlashTraj (.ftraj) must be a directory containing header.bin, chunks.idx, and pos.bin; this file is a ZIP archive. Extract it first or rename it to .zip."
        } else {
            "FlashTraj (.ftraj) must be a directory containing header.bin, chunks.idx, and pos.bin, not a single file."
        };
        return Err(AppError::bad_request("FTRAJ_INVALID", msg));
    }
    let overridden = check_size_limit(&path, settings, force)?;
    let hint = parse_format_hint(format_hint).or_else(|| {
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        detect_structure_kind(name).and_then(|k| parse_format_hint(Some(k)))
    });
    let detected = hint.or_else(|| detect_format(&path));
    // Skip caching volumetric grids (cube/CHGCAR) so huge voxel buffers are not pinned in RAM.
    let cacheable = !matches!(detected, Some(FormatKind::Cube | FormatKind::Chgcar));
    let key = cacheable
        .then(|| make_reader_cache_key(&path, detected, false, 0, 0))
        .flatten();
    if let Some(ref k) = key
        && let Ok(mut guard) = reader_cache().lock()
        && let Some(cached) = guard.get(k)
    {
        return Ok((path, cached, overridden));
    }
    let reader = Arc::new(StructureReader::Strucio(AnyReader::open(
        &path, detected, cancel,
    )?));
    if cacheable
        && !matches!(reader.format(), FormatKind::Cube | FormatKind::Chgcar)
        && let Some(k) = key
        && let Ok(mut guard) = reader_cache().lock()
    {
        guard.insert(k, Arc::clone(&reader));
    }
    Ok((path, reader, overridden))
}

pub fn preview(
    security: &WorkspaceSecurity,
    settings: &Settings,
    raw_path: &str,
    format_hint: Option<&str>,
    force: bool,
    cancel: Option<&CancelToken>,
) -> AppResult<AsePreviewResponse> {
    let (path, reader, size_limit_overridden) =
        open_reader(security, settings, raw_path, format_hint, force, cancel)?;
    let n_frames = reader.len();
    if n_frames == 0 {
        return Err(AppError::new(
            "EMPTY_STRUCTURE",
            "Structure file contains no frames",
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
        ));
    }
    let initial_idx = n_frames - 1;
    let first = reader.read_frame(initial_idx)?;
    let n_atoms = first.n_atoms();
    if n_atoms > settings.viewer.ase.max_atoms && !force {
        return Err(AppError::payload_too_large(
            "TOO_MANY_ATOMS",
            format!("Atom count {n_atoms} exceeds limit {}", settings.viewer.ase.max_atoms),
        ));
    }
    let fmt = format_display_name(reader.format()).to_string();
    let (file_incomplete, scan_completed, warnings) = match reader.report() {
        Some(rep) => (
            rep.file_incomplete,
            rep.scan_completed,
            rep.warnings
                .iter()
                .map(|w| format!("{}: {}", w.code, w.message))
                .collect(),
        ),
        None => (false, true, Vec::new()),
    };
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let transport = if settings.viewer.ase.prefer_binary {
        "binary-available"
    } else {
        "json"
    };
    let digits = settings.viewer.ase.json_round_digits;
    let frame_dto = frame_to_dto(&first, initial_idx, true, digits);
    let topology_stable = if n_frames <= 1 || reader.format() == FormatKind::FlashTraj {
        true
    } else {
        let same_topo = |other: &Frame| {
            other.numbers == first.numbers && other.pbc == first.pbc
        };
        let check_0 = reader.read_frame(0).map(|f| same_topo(&f)).unwrap_or(false);
        let check_mid = if n_frames > 2 && check_0 {
            reader
                .read_frame(n_frames / 2)
                .map(|f| same_topo(&f))
                .unwrap_or(false)
        } else {
            check_0
        };
        check_0 && check_mid
    };
    let has_global_metrics = matches!(
        reader.format(),
        FormatKind::AseTraj | FormatKind::Outcar | FormatKind::AseDb | FormatKind::FlashTraj
    );
    let preferred = reader.preferred_chunk_frames(settings.viewer.ase.binary_chunk_frames);
    Ok(AsePreviewResponse {
        path: path.to_string_lossy().to_string(),
        name,
        format: Some(fmt),
        transport,
        is_trajectory: n_frames > 1,
        n_frames,
        n_atoms,
        initial_frame_index: initial_idx,
        topology_stable,
        size_limit_overridden,
        frame: frame_dto,
        file_incomplete,
        scan_completed,
        warnings,
        has_global_metrics,
        preferred_chunk_frames: Some(preferred),
    })
}

fn build_metric_series(values: &[Option<f64>], step: usize) -> Option<AseMetricsPointSeries> {
    let mut indices = Vec::new();
    let mut vals = Vec::new();
    let mut min_frame = None;
    let mut min_value = f64::INFINITY;
    let mut max_frame = None;
    let mut max_value = f64::NEG_INFINITY;
    for (i, opt) in values.iter().enumerate() {
        let Some(v) = opt.filter(|x| x.is_finite()) else {
            continue;
        };
        if v < min_value {
            min_value = v;
            min_frame = Some(i);
        }
        if v > max_value {
            max_value = v;
            max_frame = Some(i);
        }
        if i % step == 0 || i + 1 == values.len() {
            indices.push(i);
            vals.push(v);
        }
    }
    if indices.is_empty() {
        return None;
    }
    Some(AseMetricsPointSeries {
        indices,
        values: vals,
        min_frame,
        min_value: min_frame.map(|_| min_value),
        max_frame,
        max_value: max_frame.map(|_| max_value),
    })
}

pub fn metrics(
    security: &WorkspaceSecurity,
    settings: &Settings,
    raw_path: &str,
    format_hint: Option<&str>,
    force: bool,
    max_points: usize,
    cancel: Option<&CancelToken>,
) -> AppResult<AseMetricsResponse> {
    let (path, reader, _) =
        open_reader(security, settings, raw_path, format_hint, force, cancel)?;
    let n_frames = reader.len();
    let cap = max_points.clamp(10, 50_000);
    let step = (n_frames / cap).max(1);
    let sampled = step > 1;
    let energies = reader.energies()?;
    let fmax_vals = reader.fmax_all(true, cancel)?;
    let energy = build_metric_series(&energies, step);
    let fmax = build_metric_series(&fmax_vals, step);
    let available = energy.is_some() || fmax.is_some();
    Ok(AseMetricsResponse {
        path: path.to_string_lossy().to_string(),
        format: Some(format_display_name(reader.format()).to_string()),
        n_frames,
        available,
        sampled,
        energy,
        fmax,
    })
}

pub fn read_single_frame(
    security: &WorkspaceSecurity,
    settings: &Settings,
    raw_path: &str,
    frame_index: usize,
    format_hint: Option<&str>,
    force: bool,
    cancel: Option<&CancelToken>,
) -> AppResult<AseFrameDto> {
    let (_, reader, _) =
        open_reader(security, settings, raw_path, format_hint, force, cancel)?;
    if frame_index >= reader.len() {
        return Err(AppError::bad_request(
            "INVALID_FRAME_INDEX",
            format!("frame index {frame_index} out of range (0..{})", reader.len()),
        ));
    }
    let frame = reader.read_frame(frame_index)?;
    Ok(frame_to_dto(
        &frame,
        frame_index,
        true,
        settings.viewer.ase.json_round_digits,
    ))
}

pub fn read_frame_chunk(
    security: &WorkspaceSecurity,
    settings: &Settings,
    raw_path: &str,
    start: usize,
    count: usize,
    stride: usize,
    format_hint: Option<&str>,
    force: bool,
    cancel: Option<&CancelToken>,
) -> AppResult<AseFrameChunkResponse> {
    let (_, reader, _) =
        open_reader(security, settings, raw_path, format_hint, force, cancel)?;
    let total = reader.len();
    let step = stride.max(1);
    let limit = count.clamp(1, settings.viewer.ase.stream_chunk_frames);
    let digits = settings.viewer.ase.json_round_digits;
    let mut frames = Vec::new();
    let mut idx = start;
    while idx < total && frames.len() < limit {
        if let Some(tok) = cancel {
            tok.check()?;
        }
        let frame = reader.read_frame(idx)?;
        frames.push(frame_to_dto(&frame, idx, frames.is_empty(), digits));
        idx = idx.saturating_add(step);
    }
    Ok(AseFrameChunkResponse {
        start,
        count: frames.len(),
        frames,
    })
}

pub fn encode_cwb1_chunk(
    reader: &StructureReader,
    path: &Path,
    start: usize,
    count: usize,
    stride: usize,
    codec: PositionCodec,
    cancel: Option<&CancelToken>,
) -> AppResult<(Vec<u8>, usize)> {
    let total = reader.len();
    let step = stride.max(1);
    let mut indices = Vec::new();
    let mut frame_indices = Vec::new();
    let mut idx = start;
    while idx < total && indices.len() < count {
        indices.push(idx);
        frame_indices.push(idx as i32);
        idx = idx.saturating_add(step);
    }
    if indices.is_empty() {
        return Err(AppError::bad_request("INVALID_FRAME_RANGE", "No frames in requested range"));
    }
    if let Some(tok) = cancel {
        tok.check()?;
    }

    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let path_str = path.to_string_lossy().to_string();
    let fmt = format_display_name(reader.format());
    let meta = Cwb1Meta {
        start,
        n_frames_total: total,
        path: &path_str,
        name: &name,
        format: fmt,
        frame_indices: if step > 1 { Some(&frame_indices) } else { None },
    };

    if let Some(batch) = reader.read_batch_f32(&indices)? {
        let encoded = encode_cwb1(&batch, &meta, codec)?;
        return Ok((encoded, indices.len()));
    }

    let mut frames = Vec::with_capacity(indices.len());
    for &frame_idx in &indices {
        if let Some(tok) = cancel {
            tok.check()?;
        }
        frames.push(reader.read_frame(frame_idx)?);
    }
    let first = &frames[0];
    let uniform_topology = frames
        .iter()
        .skip(1)
        .all(|f| f.numbers == first.numbers && f.pbc == first.pbc);
    let encoded = if uniform_topology {
        let batch = FrameBatchF32::from_frames(&frames)?;
        encode_cwb1(&batch, &meta, codec)?
    } else {
        encode_cwb1_variable(&frames, &meta)?
    };
    Ok((encoded, frames.len()))
}

// ---------------------------------------------------------------------------
// Volumetric preview (CHGCAR / LOCPOT / ELFCAR / Gaussian cube)
// ---------------------------------------------------------------------------

const VOLUME_MAX_EDGE: usize = 112;
const VOLUME_MAX_AXIS: usize = 65_536;
const VOLUME_MAX_VOXELS: usize = 128_000_000;

fn det3(c: &[f64; 9]) -> f64 {
    c[0] * (c[4] * c[8] - c[5] * c[7])
        - c[1] * (c[3] * c[8] - c[5] * c[6])
        + c[2] * (c[3] * c[7] - c[4] * c[6])
}

fn linspace_round_indices(size: usize, max_edge: usize) -> Vec<usize> {
    let n = size.min(max_edge);
    if n <= 1 {
        return vec![0];
    }
    let last = (size - 1) as f64;
    let denom = (n - 1) as f64;
    (0..n)
        .map(|i| ((last * (i as f64) / denom).round() as usize).min(size - 1))
        .collect()
}

pub fn volume_binary(
    security: &WorkspaceSecurity,
    settings: &Settings,
    raw_path: &str,
    force: bool,
    cancel: Option<&CancelToken>,
) -> AppResult<Vec<u8>> {
    let path = security.resolve_path(Some(raw_path))?;
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let Some(grid_fmt) = grid_format(name) else {
        return Err(AppError::unsupported_media_type(
            "NOT_A_VOLUME",
            "File is not a supported volumetric grid (CHGCAR/LOCPOT/ELFCAR/cube)",
        ));
    };
    let (_, reader, _) = open_reader(security, settings, raw_path, Some(grid_fmt), force, cancel)?;
    let vol = reader.volume().ok_or_else(|| {
        AppError::unsupported_media_type("NO_VOLUME_DATA", "File does not contain volumetric grid data")
    })?;
    encode_volume_blob(vol, grid_fmt)
}

fn encode_volume_blob(vol: &Volume, grid_fmt: &str) -> AppResult<Vec<u8>> {
    let (nx, ny, nz) = (vol.shape[0], vol.shape[1], vol.shape[2]);
    if nx < 2 || ny < 2 || nz < 2 {
        return Err(AppError::new(
            "INVALID_SCIENTIFIC_DATA",
            "Grid dimensions must each be >= 2",
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
        ));
    }
    let total_voxels = nx
        .checked_mul(ny)
        .and_then(|v| v.checked_mul(nz))
        .ok_or_else(|| {
            AppError::new(
                "GRID_TOO_LARGE",
                "Grid exceeds preview limits",
                axum::http::StatusCode::PAYLOAD_TOO_LARGE,
            )
        })?;
    if total_voxels > VOLUME_MAX_VOXELS || nx.max(ny).max(nz) > VOLUME_MAX_AXIS {
        return Err(AppError::new(
            "GRID_TOO_LARGE",
            "Grid exceeds preview limits",
            axum::http::StatusCode::PAYLOAD_TOO_LARGE,
        ));
    }
    let cell = vol.frame.cell.unwrap_or([0.0; 9]);
    let cell_vol = det3(&cell).abs();
    if !cell_vol.is_finite() || cell_vol < 1e-12 {
        return Err(AppError::new(
            "INVALID_SCIENTIFIC_DATA",
            "Grid cell volume is invalid or degenerate",
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
        ));
    }
    let expected = nx.saturating_mul(ny).saturating_mul(nz);
    if vol.data.len() != expected {
        return Err(AppError::new(
            "INVALID_SCIENTIFIC_DATA",
            "Grid voxel buffer size mismatch",
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
        ));
    }

    let periodic = grid_fmt != "cube";
    let density_scale = if grid_fmt == "vasp-density" {
        1.0 / cell_vol
    } else {
        1.0
    };

    let idx0 = linspace_round_indices(nx, VOLUME_MAX_EDGE);
    let idx1 = linspace_round_indices(ny, VOLUME_MAX_EDGE);
    let idx2 = linspace_round_indices(nz, VOLUME_MAX_EDGE);
    let (sx, sy, sz) = (idx0.len(), idx1.len(), idx2.len());
    let (ox, oy, oz) = if periodic {
        (sx + 1, sy + 1, sz + 1)
    } else {
        (sx, sy, sz)
    };

    let build_axis = |idxs: &[usize], size: usize| -> Vec<f64> {
        let denom = if periodic { size } else { size - 1 } as f64;
        let mut ax: Vec<f64> = idxs.iter().map(|&i| (i as f64) / denom).collect();
        if periodic {
            ax.push(1.0);
        }
        ax
    };
    let axes = vec![
        build_axis(&idx0, nx),
        build_axis(&idx1, ny),
        build_axis(&idx2, nz),
    ];

    let mut grid = vec![0.0f32; ox * oy * oz];
    let mut min_val = f32::INFINITY;
    let mut max_val = f32::NEG_INFINITY;
    for (gx, &ix) in idx0.iter().enumerate() {
        for (gy, &iy) in idx1.iter().enumerate() {
            for (gz, &iz) in idx2.iter().enumerate() {
                let src_idx = if periodic {
                    // VASP volumetric grids are stored in Fortran column-major order.
                    ix + nx * (iy + ny * iz)
                } else {
                    // Gaussian cube files are stored in C row-major order.
                    (ix * ny + iy) * nz + iz
                };
                let raw = vol.data[src_idx] as f64 * density_scale;
                let vf = raw as f32;
                if !vf.is_finite() {
                    return Err(AppError::new(
                        "INVALID_SCIENTIFIC_DATA",
                        "Grid contains non-finite values",
                        axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                    ));
                }
                if vf < min_val {
                    min_val = vf;
                }
                if vf > max_val {
                    max_val = vf;
                }
                grid[(gx * oy + gy) * oz + gz] = vf;
            }
        }
    }
    if periodic {
        // Wrap-pad +1 along each axis to close the periodic unit cell, matching scientific_preview.py.
        for gx in 0..sx {
            for gy in 0..sy {
                let src = grid[(gx * oy + gy) * oz];
                grid[(gx * oy + gy) * oz + sz] = src;
            }
        }
        for gx in 0..sx {
            for gz in 0..oz {
                let src = grid[(gx * oy) * oz + gz];
                grid[(gx * oy + sy) * oz + gz] = src;
            }
        }
        for gy in 0..oy {
            for gz in 0..oz {
                let src = grid[gy * oz + gz];
                grid[(sx * oy + gy) * oz + gz] = src;
            }
        }
    }

    let cell_rows: Vec<[f64; 3]> = vec![
        [cell[0], cell[1], cell[2]],
        [cell[3], cell[4], cell[5]],
        [cell[6], cell[7], cell[8]],
    ];
    let symbols: Vec<String> = vol
        .frame
        .numbers
        .iter()
        .map(|&z| symbol_for_number(z).to_string())
        .collect();
    let positions: Vec<[f64; 3]> = vol
        .frame
        .positions
        .chunks_exact(3)
        .map(|p| [p[0], p[1], p[2]])
        .collect();
    let header = json!({
        "format": grid_fmt,
        "periodic": periodic,
        "source_shape": [nx, ny, nz],
        "shape": [ox, oy, oz],
        "axes": axes,
        "origin": vol.origin,
        "cell": cell_rows,
        "symbols": symbols,
        "positions": positions,
        "min": min_val,
        "max": max_val,
    })
    .to_string()
    .into_bytes();
    let mut out = Vec::with_capacity(4 + header.len() + grid.len() * 4);
    out.extend_from_slice(&(header.len() as u32).to_le_bytes());
    out.extend_from_slice(&header);
    for &v in &grid {
        out.extend_from_slice(&v.to_le_bytes());
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// OUTCAR vibrational frequencies preview (pure Rust)
// ---------------------------------------------------------------------------

pub fn frequencies_json(
    security: &WorkspaceSecurity,
    settings: &Settings,
    raw_path: &str,
    force: bool,
    cancel: Option<&CancelToken>,
) -> AppResult<Value> {
    let (path, reader, _) =
        open_reader(security, settings, raw_path, Some("outcar"), force, cancel)?;
    let text = fs::read_to_string(&path)?;
    let modes = parse_outcar_frequencies(&text);
    let last_frame = reader.read_frame(reader.len().saturating_sub(1))?;
    let symbols: Vec<String> = last_frame
        .numbers
        .iter()
        .map(|&z| symbol_for_number(z).to_string())
        .collect();
    let cell: Option<Vec<[f64; 3]>> = last_frame.cell.map(|c| {
        vec![
            [c[0], c[1], c[2]],
            [c[3], c[4], c[5]],
            [c[6], c[7], c[8]],
        ]
    });
    Ok(json!({
        "modes": modes,
        "symbols": symbols,
        "cell": cell,
    }))
}

fn parse_outcar_frequencies(text: &str) -> Vec<Value> {
    let mut modes = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i].trim();
        let is_mode_header = (line.contains("f  =") || line.contains("f/i=")) && line.contains("cm-1");
        if is_mode_header {
            let imaginary = line.contains("f/i=");
            let parse_after = |marker: &str| -> Option<f64> {
                line.split(marker)
                    .next()
                    .and_then(|before| before.split_whitespace().last())
                    .and_then(|s| s.parse::<f64>().ok())
            };
            let thz = parse_after("THz").unwrap_or(0.0);
            let cm = parse_after("cm-1").unwrap_or(0.0);
            let mev = parse_after("meV").unwrap_or(0.0);
            let sign = if imaginary { -1.0 } else { 1.0 };
            let mut positions: Vec<[f64; 3]> = Vec::new();
            let mut vectors: Vec<[f64; 3]> = Vec::new();
            let mut j = i + 2;
            while j < lines.len() {
                let row = lines[j].trim();
                if row.is_empty() || row.starts_with('-') || row.starts_with("Eigenvectors") {
                    break;
                }
                let cols: Vec<f64> = row
                    .split_whitespace()
                    .filter_map(|t| t.parse::<f64>().ok())
                    .collect();
                if cols.len() == 6 {
                    positions.push([cols[0], cols[1], cols[2]]);
                    vectors.push([cols[3], cols[4], cols[5]]);
                } else {
                    break;
                }
                j += 1;
            }
            modes.push(json!({
                "index": modes.len(),
                "imaginary": imaginary,
                "thz": sign * thz.abs(),
                "cm": sign * cm.abs(),
                "mev": sign * mev.abs(),
                "positions": positions,
                "vectors": vectors,
            }));
            i = j;
            continue;
        }
        i += 1;
    }
    modes
}

// ---------------------------------------------------------------------------
// Covalent radii, bond graph, fragments & dynamic display rules
// ---------------------------------------------------------------------------

fn covalent_radius(z: u8) -> f64 {
    match z {
        1 => 0.31,
        2 => 0.28,
        3 => 1.28,
        4 => 0.96,
        5 => 0.84,
        6 => 0.76,
        7 => 0.71,
        8 => 0.66,
        9 => 0.57,
        10 => 0.58,
        11 => 1.66,
        12 => 1.41,
        13 => 1.21,
        14 => 1.11,
        15 => 1.07,
        16 => 1.05,
        17 => 1.02,
        18 => 1.06,
        19 => 2.03,
        20 => 1.76,
        22 => 1.60,
        24 => 1.39,
        25 => 1.39,
        26 => 1.32,
        27 => 1.26,
        28 => 1.24,
        29 => 1.32,
        30 => 1.22,
        35 => 1.20,
        42 => 1.54,
        44 => 1.46,
        45 => 1.42,
        46 => 1.39,
        47 => 1.45,
        48 => 1.44,
        50 => 1.39,
        53 => 1.39,
        74 => 1.62,
        76 => 1.44,
        77 => 1.41,
        78 => 1.36,
        79 => 1.36,
        82 => 1.46,
        _ => 1.35,
    }
}

fn minimum_image_delta(
    frame: &Frame,
    a: [f64; 3],
    b: [f64; 3],
    use_pbc: bool,
) -> [f64; 3] {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let dz = b[2] - a[2];
    if !use_pbc {
        return [dx, dy, dz];
    }
    let Some(cell) = frame.cell.filter(|c| is_nonzero_cell(c)) else {
        return [dx, dy, dz];
    };
    if !frame.pbc.iter().any(|&p| p) {
        return [dx, dy, dz];
    }
    let Some(mut frac) = cartesian_to_fractional(&[dx, dy, dz], &cell) else {
        return [dx, dy, dz];
    };
    for k in 0..3 {
        if frame.pbc[k] {
            frac[k] -= frac[k].round();
        }
    }
    let cart = fractional_to_cartesian(&frac, &cell);
    [cart[0], cart[1], cart[2]]
}

fn build_adjacency(frame: &Frame, bond_scale: f64, use_pbc: bool) -> Vec<Vec<usize>> {
    let n = frame.n_atoms();
    let mut adj = vec![Vec::new(); n];
    if n <= 1 {
        return adj;
    }
    let scale = bond_scale.clamp(0.4, 3.0);
    let radii: Vec<f64> = frame
        .numbers
        .iter()
        .map(|&z| covalent_radius(z.clamp(0, u8::MAX as i32) as u8))
        .collect();
    for i in 0..n {
        let pi = [
            frame.positions[i * 3],
            frame.positions[i * 3 + 1],
            frame.positions[i * 3 + 2],
        ];
        for j in (i + 1)..n {
            let pj = [
                frame.positions[j * 3],
                frame.positions[j * 3 + 1],
                frame.positions[j * 3 + 2],
            ];
            let cutoff = (radii[i] + radii[j]) * scale;
            let d = minimum_image_delta(frame, pi, pj, use_pbc);
            let dist2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
            if dist2 > 1e-6 && dist2 <= cutoff * cutoff {
                adj[i].push(j);
                adj[j].push(i);
            }
        }
    }
    adj
}

fn connected_components(adj: &[Vec<usize>]) -> (Vec<Vec<usize>>, Vec<usize>) {
    let n = adj.len();
    let mut comp_id = vec![usize::MAX; n];
    let mut comps = Vec::new();
    let mut q = VecDeque::new();
    for start in 0..n {
        if comp_id[start] != usize::MAX {
            continue;
        }
        let cid = comps.len();
        comp_id[start] = cid;
        q.push_back(start);
        let mut members = Vec::new();
        while let Some(u) = q.pop_front() {
            members.push(u);
            for &v in &adj[u] {
                if comp_id[v] == usize::MAX {
                    comp_id[v] = cid;
                    q.push_back(v);
                }
            }
        }
        members.sort_unstable();
        comps.push(members);
    }
    (comps, comp_id)
}

fn hill_formula(numbers: &[i32], indices: &[usize]) -> String {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for &idx in indices {
        let sym = symbol_for_number(numbers[idx]).to_string();
        *counts.entry(sym).or_insert(0) += 1;
    }
    let mut parts = Vec::new();
    let push_sym = |parts: &mut Vec<String>, sym: &str, c: usize| {
        if c == 1 {
            parts.push(sym.to_string());
        } else {
            parts.push(format!("{sym}{c}"));
        }
    };
    if let Some(c) = counts.remove("C") {
        push_sym(&mut parts, "C", c);
        if let Some(h) = counts.remove("H") {
            push_sym(&mut parts, "H", h);
        }
    }
    for (sym, c) in counts {
        push_sym(&mut parts, &sym, c);
    }
    parts.join("")
}

pub fn query_fragments(
    security: &WorkspaceSecurity,
    settings: &Settings,
    req: &AseFragmentRequest,
    cancel: Option<&CancelToken>,
) -> AppResult<AseFragmentResponse> {
    let (_, reader, _) = open_reader(
        security,
        settings,
        &req.path,
        req.format.as_deref(),
        req.force,
        cancel,
    )?;
    if req.frame_index >= reader.len() {
        return Err(AppError::bad_request("INVALID_FRAME_INDEX", "Frame index out of range"));
    }
    let frame = reader.read_frame(req.frame_index)?;
    let n = frame.n_atoms();
    let adj = build_adjacency(&frame, req.bond_scale, req.use_pbc);
    let (comps, comp_id) = connected_components(&adj);
    let comp_formulas: Vec<String> = comps
        .iter()
        .map(|m| hill_formula(&frame.numbers, m))
        .collect();

    let seeds: Vec<usize> = req.seed_atoms.iter().copied().filter(|&i| i < n).collect();
    let mut selected = HashSet::new();
    let mut wrapped_positions: Option<Vec<[f64; 3]>> = None;

    match req.mode.as_str() {
        "whole_molecule_wrap" => {
            let mut pos: Vec<[f64; 3]> = (0..n)
                .map(|i| {
                    [
                        frame.positions[i * 3],
                        frame.positions[i * 3 + 1],
                        frame.positions[i * 3 + 2],
                    ]
                })
                .collect();
            for members in &comps {
                if members.len() <= 1 {
                    continue;
                }
                let mut visited = HashSet::new();
                let mut q = VecDeque::new();
                visited.insert(members[0]);
                q.push_back(members[0]);
                while let Some(u) = q.pop_front() {
                    let pu = pos[u];
                    for &v in &adj[u] {
                        if visited.insert(v) {
                            let d = minimum_image_delta(&frame, pu, pos[v], req.use_pbc);
                            pos[v] = [pu[0] + d[0], pu[1] + d[1], pu[2] + d[2]];
                            q.push_back(v);
                        }
                    }
                }
            }
            wrapped_positions = Some(pos);
            for i in 0..n {
                selected.insert(i);
            }
        }
        "same_formula" => {
            let target_formulas: HashSet<&str> = seeds
                .iter()
                .map(|&s| comp_formulas[comp_id[s]].as_str())
                .collect();
            for (cid, members) in comps.iter().enumerate() {
                if target_formulas.contains(comp_formulas[cid].as_str()) {
                    selected.extend(members.iter().copied());
                }
            }
        }
        "within_radius" => {
            let r = req.radius.unwrap_or(3.5).clamp(0.01, 50.0);
            let r2 = r * r;
            let mut hit = HashSet::new();
            for i in 0..n {
                let pi = [
                    frame.positions[i * 3],
                    frame.positions[i * 3 + 1],
                    frame.positions[i * 3 + 2],
                ];
                for &s in &seeds {
                    let ps = [
                        frame.positions[s * 3],
                        frame.positions[s * 3 + 1],
                        frame.positions[s * 3 + 2],
                    ];
                    let d = minimum_image_delta(&frame, ps, pi, req.use_pbc);
                    if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] <= r2 {
                        hit.insert(i);
                        break;
                    }
                }
            }
            if req.expand_fragments {
                for idx in hit {
                    selected.extend(comps[comp_id[idx]].iter().copied());
                }
            } else {
                selected = hit;
            }
        }
        _ => {
            // connected
            for &s in &seeds {
                selected.extend(comps[comp_id[s]].iter().copied());
            }
        }
    }

    let mut atom_indices: Vec<usize> = selected.into_iter().collect();
    atom_indices.sort_unstable();
    let mut matched_cids = HashSet::new();
    for &idx in &atom_indices {
        matched_cids.insert(comp_id[idx]);
    }
    let mut formulas: Vec<String> = matched_cids
        .iter()
        .map(|&cid| comp_formulas[cid].clone())
        .collect();
    formulas.sort();
    formulas.dedup();
    Ok(AseFragmentResponse {
        frame_index: req.frame_index,
        mode: req.mode.clone(),
        atom_indices,
        fragment_count: matched_cids.len(),
        formulas,
        wrapped_positions,
    })
}

fn style_code(style: &str) -> u8 {
    match style {
        "stick" => 0,
        "sphere" => 1,
        "line" => 2,
        "dim" => 3,
        "hidden" => 4,
        _ => 0,
    }
}

pub fn evaluate_dynamic_display(
    security: &WorkspaceSecurity,
    settings: &Settings,
    req: &AseDynamicDisplayRequest,
    cancel: Option<&CancelToken>,
) -> AppResult<AseDynamicDisplayResponse> {
    let (_, reader, _) = open_reader(
        security,
        settings,
        &req.path,
        req.format.as_deref(),
        req.force,
        cancel,
    )?;
    if req.frame_index >= reader.len() {
        return Err(AppError::bad_request("INVALID_FRAME_INDEX", "Frame index out of range"));
    }
    let frame = reader.read_frame(req.frame_index)?;
    let n = frame.n_atoms();
    let adj = build_adjacency(&frame, req.bond_scale, req.use_pbc);
    let (comps, comp_id) = connected_components(&adj);
    let comp_formulas: Vec<String> = comps
        .iter()
        .map(|m| hill_formula(&frame.numbers, m))
        .collect();
    let mut formula_counts: HashMap<String, usize> = HashMap::new();
    for f in &comp_formulas {
        *formula_counts.entry(f.clone()).or_insert(0) += 1;
    }
    let mut available_formulas: Vec<String> = formula_counts.keys().cloned().collect();
    available_formulas.sort();

    let fixed_set: HashSet<usize> = frame.fixed_indices().into_iter().collect();
    let mut atom_modes = vec![style_code(&req.default_style); n];
    let mut rule_match_counts = BTreeMap::new();

    for rule in &req.rules {
        if !rule.enabled {
            continue;
        }
        let code = style_code(&rule.style);
        let mut matched = HashSet::new();
        match rule.rule_type.as_str() {
            "formula" => {
                let want: HashSet<&str> = rule.formulas.iter().map(String::as_str).collect();
                for (cid, members) in comps.iter().enumerate() {
                    if want.contains(comp_formulas[cid].as_str()) {
                        matched.extend(members.iter().copied());
                    }
                }
            }
            "shell" => {
                let anchors: Vec<usize> = if rule.anchor_type == "atoms" {
                    rule.anchor_atoms.iter().copied().filter(|&i| i < n).collect()
                } else {
                    let syms: HashSet<&str> =
                        rule.anchor_elements.iter().map(String::as_str).collect();
                    (0..n)
                        .filter(|&i| syms.contains(symbol_for_number(frame.numbers[i])))
                        .collect()
                };
                let r2 = rule.radius * rule.radius;
                let mut inside = HashSet::new();
                for i in 0..n {
                    let pi = [
                        frame.positions[i * 3],
                        frame.positions[i * 3 + 1],
                        frame.positions[i * 3 + 2],
                    ];
                    for &a in &anchors {
                        let pa = [
                            frame.positions[a * 3],
                            frame.positions[a * 3 + 1],
                            frame.positions[a * 3 + 2],
                        ];
                        let d = minimum_image_delta(&frame, pa, pi, req.use_pbc);
                        if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] <= r2 {
                            inside.insert(i);
                            break;
                        }
                    }
                }
                if rule.expand_fragments {
                    let cids: HashSet<usize> = inside.iter().map(|&i| comp_id[i]).collect();
                    inside.clear();
                    for cid in cids {
                        inside.extend(comps[cid].iter().copied());
                    }
                }
                if rule.outside {
                    for i in 0..n {
                        if !inside.contains(&i) {
                            matched.insert(i);
                        }
                    }
                } else {
                    matched = inside;
                }
            }
            "coordination" => {
                let syms: HashSet<&str> = rule.elements.iter().map(String::as_str).collect();
                for i in 0..n {
                    if !syms.is_empty() && !syms.contains(symbol_for_number(frame.numbers[i])) {
                        continue;
                    }
                    let deg = adj[i].len();
                    let ok = match rule.operator.as_str() {
                        "eq" => deg == rule.count,
                        "ne" => deg != rule.count,
                        "lt" => deg < rule.count,
                        "le" => deg <= rule.count,
                        "gt" => deg > rule.count,
                        "ge" => deg >= rule.count,
                        _ => deg != rule.count,
                    };
                    if ok {
                        matched.insert(i);
                    }
                }
            }
            "slice" => {
                let axis = match rule.axis.as_str() {
                    "x" => 0,
                    "y" => 1,
                    _ => 2,
                };
                for i in 0..n {
                    let p = [
                        frame.positions[i * 3],
                        frame.positions[i * 3 + 1],
                        frame.positions[i * 3 + 2],
                    ];
                    let val = if rule.fractional {
                        frame
                            .cell
                            .and_then(|c| cartesian_to_fractional(&p, &c))
                            .map(|f| f[axis])
                            .unwrap_or(p[axis])
                    } else {
                        p[axis]
                    };
                    let ok_min = rule.min_val.map(|m| val >= m).unwrap_or(true);
                    let ok_max = rule.max_val.map(|m| val <= m).unwrap_or(true);
                    if ok_min && ok_max {
                        matched.insert(i);
                    }
                }
            }
            "minority" => {
                let total_comps = comps.len().max(1) as f64;
                for (cid, members) in comps.iter().enumerate() {
                    let frac = formula_counts
                        .get(&comp_formulas[cid])
                        .copied()
                        .unwrap_or(0) as f64
                        / total_comps;
                    let is_minor = frac <= rule.max_fraction;
                    if is_minor != rule.invert {
                        matched.extend(members.iter().copied());
                    }
                }
            }
            "element_fixed" => {
                let syms: HashSet<&str> = rule.elements.iter().map(String::as_str).collect();
                for i in 0..n {
                    let sym_ok = syms.is_empty() || syms.contains(symbol_for_number(frame.numbers[i]));
                    let fix_ok = !rule.fixed_only || fixed_set.contains(&i);
                    if sym_ok && fix_ok {
                        matched.insert(i);
                    }
                }
            }
            _ => {}
        }
        rule_match_counts.insert(rule.id.clone(), matched.len());
        for idx in matched {
            atom_modes[idx] = code;
        }
    }

    Ok(AseDynamicDisplayResponse {
        frame_index: req.frame_index,
        atom_modes,
        rule_match_counts,
        available_formulas,
    })
}
