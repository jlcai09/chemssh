use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use strucio_core::{
    cartesian_to_fractional, detect_format, fractional_to_cartesian, is_nonzero_cell,
    symbol_for_number, AnyReader, CancelToken, FormatKind, Frame, FrameBatchF32, Volume,
};
use strucio_wire::{Cwb1Meta, PositionCodec, encode_cwb1_variable};

use crate::services::cwb1_qdelta::encode_cwb1_adaptive;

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

    /// Returns an exact atom count only for formats that guarantee fixed topology across all
    /// frames, avoiding an extra frame decode before chunk sizing.
    pub fn n_atoms_hint(&self) -> Option<usize> {
        match self {
            Self::Strucio(_) => None,
            Self::FlashTraj(r) => Some(r.n_atoms()),
        }
    }

    pub fn read_frame_for_preview(&self, idx: usize) -> AppResult<(Frame, Option<f64>)> {
        match self {
            Self::Strucio(r) => {
                let frame = r.read_frame(idx)?;
                let fmax = frame.fmax(true).filter(|v| v.is_finite());
                Ok((frame, fmax))
            }
            Self::FlashTraj(r) => r.read_frame_for_preview(idx),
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
            Self::FlashTraj(r) => Ok(r.fmax_all_with_cancel(cancel)),
        }
    }

    pub fn preferred_chunk_frames(&self, default_chunk: usize) -> Option<usize> {
        match self {
            Self::Strucio(_) => None,
            Self::FlashTraj(r) => {
                let upper = r.chunk_frames.min(default_chunk).max(1);
                let min_div = upper.min(8);
                Some(
                    (min_div..=upper)
                        .rev()
                        .find(|d| r.chunk_frames % d == 0)
                        .unwrap_or(upper),
                )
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

fn max_atoms_error(n_atoms: usize, limit: usize) -> AppError {
    AppError::payload_too_large(
        "STRUCTURE_TOO_MANY_ATOMS",
        format!("Structure has {n_atoms} atoms; limit is {limit}."),
    )
}

fn max_frames_error(limit: usize) -> AppError {
    AppError::payload_too_large(
        "STRUCTURE_TOO_MANY_FRAMES",
        format!("Structure has more than {limit} frames."),
    )
}

fn frame_out_of_range_error(index: usize, total: usize) -> AppError {
    AppError::not_found(
        "FRAME_INDEX_OUT_OF_RANGE",
        format!("Frame index is outside range: {index} (total {total})"),
    )
}

fn request_cancelled_error() -> AppError {
    AppError::new(
        "REQUEST_CANCELLED",
        "Request was cancelled",
        StatusCode::from_u16(499).unwrap_or(StatusCode::REQUEST_TIMEOUT),
    )
}

fn is_native_indexed_format(fmt: FormatKind) -> bool {
    matches!(
        fmt,
        FormatKind::FlashTraj | FormatKind::AseTraj | FormatKind::Outcar | FormatKind::AseDb
    )
}

fn check_frame_limit(reader: &StructureReader, settings: &Settings) -> AppResult<()> {
    let limit = if is_native_indexed_format(reader.format()) {
        settings.viewer.ase.max_indexed_frames
    } else {
        settings.viewer.ase.max_frames
    };
    if reader.len() > limit {
        return Err(max_frames_error(limit));
    }
    Ok(())
}

fn check_atoms_limit(n_atoms: usize, settings: &Settings) -> AppResult<()> {
    if n_atoms > settings.viewer.ase.max_atoms {
        return Err(max_atoms_error(n_atoms, settings.viewer.ase.max_atoms));
    }
    Ok(())
}

pub fn frame_chunk_count(
    settings: &Settings,
    n_atoms: Option<usize>,
    requested: usize,
    json_transport: bool,
) -> AppResult<usize> {
    let cfg = &settings.viewer.ase;
    let effective_atoms = match n_atoms {
        Some(n) => {
            if n > cfg.max_atoms {
                return Err(max_atoms_error(n, cfg.max_atoms));
            }
            if n == 0 {
                return Err(AppError::bad_request(
                    "STRUCTURE_PARSE_FAILED",
                    "Structure summary has an empty frame",
                ));
            }
            n
        }
        None => cfg.max_atoms,
    };
    let bytes_per_frame = effective_atoms
        .max(1)
        .saturating_mul(if json_transport { 256 } else { 32 })
        .saturating_add(256);
    let budget_bytes = cfg.max_chunk_size_mb.saturating_mul(1024 * 1024);
    let by_budget = (budget_bytes / bytes_per_frame.max(1)).max(1);
    Ok(requested.min(cfg.binary_chunk_frames).min(by_budget).max(1))
}

pub fn stream_binary_chunk_count(
    settings: &Settings,
    n_atoms: Option<usize>,
    requested: usize,
) -> AppResult<usize> {
    let cfg = &settings.viewer.ase;
    let effective_atoms = match n_atoms {
        Some(n) => {
            if n > cfg.max_atoms {
                return Err(max_atoms_error(n, cfg.max_atoms));
            }
            if n == 0 {
                return Err(AppError::bad_request(
                    "STRUCTURE_PARSE_FAILED",
                    "Structure summary has an empty frame",
                ));
            }
            n
        }
        None => cfg.max_atoms,
    };
    let bytes_per_frame = effective_atoms
        .max(1)
        .saturating_mul(18)
        .saturating_add(256);
    let budget_bytes = cfg.max_chunk_size_mb.saturating_mul(1024 * 1024);
    let by_budget = (budget_bytes / bytes_per_frame.max(1)).max(1);
    Ok(requested.min(cfg.stream_chunk_frames).min(by_budget).max(1))
}

/// Target raw payload size for the initial warmup chunk of `frames.bin-stream`
/// (`codec=raw`, `start=0`, `stride=1`). Large enough to clear the frontend's
/// 256 KiB throughput probe threshold while avoiding multi-megabyte stalls on
/// high-atom-count trajectories.
pub const STREAM_WARMUP_TARGET_BYTES: usize = 768 * 1024;

pub fn stream_warmup_chunk_count(n_atoms: Option<usize>, normal_chunk_size: usize) -> usize {
    let normal = normal_chunk_size.max(1);
    let Some(atoms) = n_atoms.filter(|&n| n > 0) else {
        return normal;
    };
    let approx_raw_frame_bytes = atoms.saturating_mul(12).saturating_add(256);
    let warmup = (STREAM_WARMUP_TARGET_BYTES / approx_raw_frame_bytes.max(1)).max(1);
    warmup.min(normal)
}

fn check_size_limit(path: &Path, settings: &Settings, force: bool) -> AppResult<bool> {
    if !path.is_file() {
        return Ok(false);
    }
    let max_bytes = settings.viewer.max_file_size_mb.saturating_mul(1024 * 1024);
    let len = fs::metadata(path)?.len();
    if len > max_bytes && !force {
        return Err(AppError::payload_too_large(
            "STRUCTURE_FILE_TOO_LARGE",
            format!("File is {len} bytes; limit is {max_bytes} bytes. Pass force=true to override."),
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
        return Err(AppError::bad_request(
            "ASE_VIEWER_DISABLED",
            "ASE structure preview is disabled",
        ));
    }
    let path = security.resolve_path_with_symlink(Some(raw_path), false)?;
    let meta = fs::symlink_metadata(&path)
        .map_err(|_| AppError::not_found("FILE_NOT_FOUND", "Structure file not found"))?;
    if meta.is_dir() && is_flashtraj_dir(&path) {
        const SIDECARS: &[&str] = &[
            "header.bin",
            "chunks.idx",
            "pos.bin",
            "forces.bin",
            "energy.f64",
            "cell.f32",
            "step.i64",
            "stress.f32",
            "fmax.f32",
        ];
        for name in SIDECARS {
            let sidecar = path.join(name);
            let sidecar_str = sidecar.to_string_lossy();
            security.resolve_path(Some(&sidecar_str))?;
        }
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
            check_frame_limit(&cached, settings)?;
            return Ok((path, cached, force));
        }
        let reader = Arc::new(StructureReader::FlashTraj(FlashTrajReader::open(
            &path,
            cache_chunks,
            cache_max_mb,
            settings.viewer.ase.flashtraj_num_threads,
        )?));
        check_frame_limit(&reader, settings)?;
        if let Some(k) = key
            && let Ok(mut guard) = reader_cache().lock()
        {
            guard.insert(k, Arc::clone(&reader));
        }
        return Ok((path, reader, force));
    }
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(AppError::bad_request(
            "NOT_A_FILE",
            format!("Path is not a file: {}", path.display()),
        ));
    }
    if path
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
    let _overridden = check_size_limit(&path, settings, force)?;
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
        check_frame_limit(&cached, settings)?;
        return Ok((path, cached, force));
    }
    let reader = Arc::new(StructureReader::Strucio(AnyReader::open(
        &path, detected, cancel,
    )?));
    check_frame_limit(&reader, settings)?;
    if cacheable
        && !matches!(reader.format(), FormatKind::Cube | FormatKind::Chgcar)
        && let Some(k) = key
        && let Ok(mut guard) = reader_cache().lock()
    {
        guard.insert(k, Arc::clone(&reader));
    }
    Ok((path, reader, force))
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
        return Err(AppError::bad_request(
            "STRUCTURE_PARSE_FAILED",
            "Structure file contains no frames",
        ));
    }
    let initial_idx = n_frames - 1;
    let (first, preview_fmax) = reader.read_frame_for_preview(initial_idx)?;
    let n_atoms = first.n_atoms();
    check_atoms_limit(n_atoms, settings)?;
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
    let transport = if settings.viewer.ase.prefer_binary && n_frames > 1 {
        "binary-available"
    } else {
        "json"
    };
    let digits = settings.viewer.ase.json_round_digits;
    let mut frame_dto = frame_to_dto(&first, initial_idx, true, digits);
    if frame_dto.fmax.is_none() {
        frame_dto.fmax = preview_fmax.filter(|v| v.is_finite());
    }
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
    let has_global_metrics = n_frames > 1
        && matches!(
            reader.format(),
            FormatKind::AseTraj | FormatKind::Outcar | FormatKind::AseDb | FormatKind::FlashTraj
        );
    let preferred_chunk_frames = reader.preferred_chunk_frames(settings.viewer.ase.binary_chunk_frames);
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
        preferred_chunk_frames,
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
    let cap = max_points.clamp(16, 4096);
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
        return Err(frame_out_of_range_error(frame_index, reader.len()));
    }
    let frame = reader.read_frame(frame_index)?;
    check_atoms_limit(frame.n_atoms(), settings)?;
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
    if count == 0 {
        return Err(AppError::bad_request(
            "INVALID_FRAME_RANGE",
            "Chunk count must be greater than 0",
        ));
    }
    let (_, reader, _) =
        open_reader(security, settings, raw_path, format_hint, force, cancel)?;
    let total = reader.len();
    if start >= total {
        return Err(frame_out_of_range_error(start, total));
    }
    let step = stride.max(1);
    let first_atoms = reader
        .n_atoms_hint()
        .or_else(|| reader.read_frame(start).ok().map(|f| f.n_atoms()));
    let limit = frame_chunk_count(settings, first_atoms, count, true)?;
    let digits = settings.viewer.ase.json_round_digits;
    let mut frames = Vec::new();
    let mut idx = start;
    while idx < total && frames.len() < limit {
        if let Some(tok) = cancel
            && tok.is_cancelled()
        {
            return Err(request_cancelled_error());
        }
        let frame = reader.read_frame(idx)?;
        check_atoms_limit(frame.n_atoms(), settings)?;
        frames.push(frame_to_dto(&frame, idx, true, digits));
        idx = idx.saturating_add(step);
    }
    if frames.is_empty() {
        return Err(frame_out_of_range_error(start, total));
    }
    Ok(AseFrameChunkResponse {
        start,
        count: frames.len(),
        frames,
    })
}

/// Stateful cursor yielding strictly increasing frame indices for streaming endpoints.
/// When `stride > 1`, non-empty ranges always include the final frame `total - 1`
/// once without duplicates whenever the range reaches the end of the trajectory.
pub struct StreamFrameCursor {
    next_idx: usize,
    total: usize,
    stride: usize,
    remaining_limit: Option<usize>,
    need_final_frame: bool,
}

impl StreamFrameCursor {
    pub fn new(total: usize, start: usize, stride: usize, count: Option<usize>) -> Self {
        let step = stride.max(1);
        let non_empty = start < total && !matches!(count, Some(0));
        let need_final_frame = non_empty && step > 1;
        Self {
            next_idx: start,
            total,
            stride: step,
            remaining_limit: count,
            need_final_frame,
        }
    }

    pub fn remaining(&self) -> usize {
        if self.total == 0 {
            return 0;
        }
        let stepped = if self.next_idx < self.total {
            (self.total - self.next_idx).div_ceil(self.stride)
        } else {
            0
        };
        let extra_final = if self.need_final_frame {
            if stepped == 0 {
                1
            } else {
                let last_stepped = self
                    .next_idx
                    .saturating_add((stepped - 1).saturating_mul(self.stride));
                usize::from(last_stepped < self.total - 1)
            }
        } else {
            0
        };
        let total_avail = stepped.saturating_add(extra_final);
        match self.remaining_limit {
            Some(lim) => total_avail.min(lim),
            None => total_avail,
        }
    }

    pub fn next_chunk(&mut self, max_frames: usize) -> Vec<usize> {
        let cap = max_frames.min(self.remaining());
        if cap == 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(cap);
        while out.len() < cap && self.next_idx < self.total {
            let idx = self.next_idx;
            out.push(idx);
            if idx == self.total - 1 {
                self.need_final_frame = false;
            }
            self.next_idx = match self.next_idx.checked_add(self.stride) {
                Some(next) => next,
                None => self.total,
            };
        }
        if out.len() < cap && self.need_final_frame && self.total > 0 {
            out.push(self.total - 1);
            self.need_final_frame = false;
        }
        if let Some(lim) = self.remaining_limit.as_mut() {
            *lim = lim.saturating_sub(out.len());
        }
        out
    }
}

fn checked_frame_indices(indices: &[usize]) -> AppResult<Vec<i32>> {
    indices
        .iter()
        .map(|&i| {
            i32::try_from(i).map_err(|_| {
                AppError::bad_request(
                    "INVALID_FRAME_RANGE",
                    format!("Frame index {i} exceeds int32 wire range"),
                )
            })
        })
        .collect()
}

pub fn encode_cwb1_indices(
    reader: &StructureReader,
    path: &Path,
    indices: &[usize],
    include_frame_indices: bool,
    codec: PositionCodec,
    max_atoms: usize,
    cancel: Option<&CancelToken>,
) -> AppResult<(Vec<u8>, usize)> {
    let total = reader.len();
    let Some(&first_idx) = indices.first() else {
        return Err(AppError::bad_request(
            "INVALID_FRAME_RANGE",
            "Chunk count must be greater than 0",
        ));
    };
    if first_idx >= total {
        return Err(frame_out_of_range_error(first_idx, total));
    }
    if let Some(tok) = cancel
        && tok.is_cancelled()
    {
        return Err(request_cancelled_error());
    }

    let frame_indices: Vec<i32> = if include_frame_indices {
        checked_frame_indices(indices)?
    } else {
        Vec::new()
    };
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let path_str = path.to_string_lossy().to_string();
    let fmt = format_display_name(reader.format());
    let meta = Cwb1Meta {
        start: first_idx,
        n_frames_total: total,
        path: &path_str,
        name: &name,
        format: fmt,
        frame_indices: if include_frame_indices {
            Some(&frame_indices)
        } else {
            None
        },
    };

    if let Some(batch) = reader.read_batch_f32(indices)? {
        if batch.n_atoms > max_atoms {
            return Err(max_atoms_error(batch.n_atoms, max_atoms));
        }
        let encoded = encode_cwb1_adaptive(&batch, &meta, codec)?;
        return Ok((encoded, indices.len()));
    }

    let mut frames = Vec::with_capacity(indices.len());
    for &frame_idx in indices {
        if let Some(tok) = cancel
            && tok.is_cancelled()
        {
            return Err(request_cancelled_error());
        }
        let frame = reader.read_frame(frame_idx)?;
        if frame.n_atoms() > max_atoms {
            return Err(max_atoms_error(frame.n_atoms(), max_atoms));
        }
        frames.push(frame);
    }
    let first = &frames[0];
    let uniform_topology = frames
        .iter()
        .skip(1)
        .all(|f| f.numbers == first.numbers && f.pbc == first.pbc);
    let encoded = if uniform_topology {
        let batch = FrameBatchF32::from_frames(&frames)?;
        encode_cwb1_adaptive(&batch, &meta, codec)?
    } else {
        encode_cwb1_variable(&frames, &meta)?
    };
    Ok((encoded, frames.len()))
}

pub fn encode_cwb1_chunk(
    reader: &StructureReader,
    path: &Path,
    start: usize,
    count: usize,
    stride: usize,
    codec: PositionCodec,
    max_atoms: usize,
    cancel: Option<&CancelToken>,
) -> AppResult<(Vec<u8>, usize)> {
    if count == 0 {
        return Err(AppError::bad_request(
            "INVALID_FRAME_RANGE",
            "Chunk count must be greater than 0",
        ));
    }
    let total = reader.len();
    if start >= total {
        return Err(frame_out_of_range_error(start, total));
    }
    let step = stride.max(1);
    let mut cursor = StreamFrameCursor::new(total, start, step, Some(count));
    let indices = cursor.next_chunk(count);
    if indices.is_empty() {
        return Err(frame_out_of_range_error(start, total));
    }
    encode_cwb1_indices(reader, path, &indices, step > 1, codec, max_atoms, cancel)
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

fn peek_cube_header(path: &Path, max_atoms: usize) -> AppResult<()> {
    let file = fs::File::open(path)
        .map_err(|_| AppError::bad_request("FILE_READ_FAILED", "Cannot read preview file"))?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    // Skip 2 comment lines
    for _ in 0..2 {
        line.clear();
        if reader.read_line(&mut line).map_err(|_| {
            AppError::bad_request("FILE_READ_FAILED", "Cannot read preview file")
        })? == 0
        {
            return Err(AppError::new(
                "INVALID_SCIENTIFIC_DATA",
                "Invalid or incomplete scientific data",
                StatusCode::UNPROCESSABLE_ENTITY,
            ));
        }
    }
    line.clear();
    if reader.read_line(&mut line).map_err(|_| {
        AppError::bad_request("FILE_READ_FAILED", "Cannot read preview file")
    })? == 0
    {
        return Err(AppError::new(
            "INVALID_SCIENTIFIC_DATA",
            "Invalid or incomplete scientific data",
            StatusCode::UNPROCESSABLE_ENTITY,
        ));
    }
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.is_empty() {
        return Err(AppError::new(
            "INVALID_SCIENTIFIC_DATA",
            "Invalid or incomplete scientific data",
            StatusCode::UNPROCESSABLE_ENTITY,
        ));
    }
    let count: i64 = parts[0].parse().map_err(|_| {
        AppError::new(
            "INVALID_SCIENTIFIC_DATA",
            "Invalid or incomplete scientific data",
            StatusCode::UNPROCESSABLE_ENTITY,
        )
    })?;
    if count.unsigned_abs() as usize > max_atoms {
        return Err(max_atoms_error(count.unsigned_abs() as usize, max_atoms));
    }
    if parts.len() > 4 {
        let nval: i64 = parts[4].parse().unwrap_or(1);
        if nval != 1 {
            return Err(AppError::new(
                "MULTIPLE_CUBE_FIELDS",
                "Export a single orbital per Cube file for preview",
                StatusCode::UNPROCESSABLE_ENTITY,
            ));
        }
    }
    if count < 0 {
        // 3 axis lines + |count| atom lines, then field count line
        let skip = 3usize.saturating_add(count.unsigned_abs() as usize);
        for _ in 0..skip {
            line.clear();
            if reader.read_line(&mut line).map_err(|_| {
                AppError::bad_request("FILE_READ_FAILED", "Cannot read preview file")
            })? == 0
            {
                return Err(AppError::new(
                    "INVALID_SCIENTIFIC_DATA",
                    "Invalid or incomplete scientific data",
                    StatusCode::UNPROCESSABLE_ENTITY,
                ));
            }
        }
        line.clear();
        if reader.read_line(&mut line).map_err(|_| {
            AppError::bad_request("FILE_READ_FAILED", "Cannot read preview file")
        })? > 0
            && let Some(first) = line.split_whitespace().next()
            && let Ok(nfields) = first.parse::<i64>()
            && nfields != 1
        {
            return Err(AppError::new(
                "MULTIPLE_CUBE_FIELDS",
                "Export a single orbital per Cube file for preview",
                StatusCode::UNPROCESSABLE_ENTITY,
            ));
        }
    }
    Ok(())
}

pub fn volume_binary(
    security: &WorkspaceSecurity,
    settings: &Settings,
    raw_path: &str,
    force: bool,
    cancel: Option<&CancelToken>,
) -> AppResult<Vec<u8>> {
    let path = security.resolve_path_with_symlink(Some(raw_path), false)?;
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let Some(grid_fmt) = grid_format(name) else {
        return Err(AppError::unsupported_media_type(
            "UNKNOWN_GRID",
            "Expected a VASP grid or Cube file",
        ));
    };
    if grid_fmt == "cube" && path.is_file() {
        peek_cube_header(&path, settings.viewer.ase.max_atoms)?;
    }
    let (_, reader, _) = open_reader(security, settings, raw_path, Some(grid_fmt), force, cancel)?;
    let vol = reader.volume().ok_or_else(|| {
        AppError::unsupported_media_type("UNKNOWN_GRID", "Expected a VASP grid or Cube file")
    })?;
    check_atoms_limit(vol.frame.n_atoms(), settings)?;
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

const FREQ_MAX_LINE_BYTES: usize = 1024 * 1024;
const FREQ_MAX_MODES: usize = 30_000;
const FREQ_MAX_VECTOR_ROWS: usize = 300_000;

fn parse_sci_f64(raw: &str) -> Option<f64> {
    let normalized = raw.replace(['D', 'd'], "E");
    let v = normalized.parse::<f64>().ok()?;
    v.is_finite().then_some(v)
}

fn parse_outcar_symbol(label: &str) -> String {
    let base = label.split('_').next().unwrap_or("").trim();
    if strucio_core::number_for_symbol(base).is_some() {
        base.to_string()
    } else {
        "X".to_string()
    }
}

fn parse_outcar_potcar_symbol(line: &str) -> Option<String> {
    if !line.contains("POTCAR:") {
        return None;
    }
    let parts: Vec<&str> = line.split_whitespace().collect();
    let raw = if line.contains("1/r") && parts.len() > 1 {
        parts[1]
    } else if parts.len() > 2 {
        parts[2]
    } else {
        return None;
    };
    let base = raw.split('_').next().unwrap_or("");
    let sym: String = base.chars().filter(|c| c.is_ascii_alphabetic()).collect();
    if sym.is_empty() {
        None
    } else {
        Some(parse_outcar_symbol(&sym))
    }
}

fn parse_outcar_mode_header(line: &str) -> Option<(usize, bool, f64, f64, f64)> {
    if !line.contains("THz") || !line.contains("cm-1") || !line.contains("meV") {
        return None;
    }
    let trimmed = line.trim_start();
    let idx_end = trimmed.find(|c: char| !c.is_ascii_digit())?;
    if idx_end == 0 {
        return None;
    }
    let index = trimmed[..idx_end].parse::<usize>().ok()?;
    let rest = trimmed[idx_end..].trim_start();
    let (imaginary, after_f) = if let Some(r) = rest.strip_prefix("f/i") {
        (true, r)
    } else if let Some(r) = rest.strip_prefix('f') {
        (false, r)
    } else {
        return None;
    };
    let after_eq = after_f.trim_start().strip_prefix('=')?.trim_start();
    let thz = parse_sci_f64(after_eq.split_whitespace().next()?)?;
    let parse_before = |marker: &str| -> Option<f64> {
        let before = line.split(marker).next()?;
        parse_sci_f64(before.split_whitespace().last()?)
    };
    let cm = parse_before("cm-1")?;
    let mev = parse_before("meV")?;
    Some((index, imaginary, thz, cm, mev))
}

fn read_bounded_line<R: BufRead>(reader: &mut R, buf: &mut String) -> AppResult<usize> {
    buf.clear();
    let mut total = 0usize;
    loop {
        let avail = reader.fill_buf().map_err(|_| {
            AppError::bad_request("FILE_READ_FAILED", "Cannot read preview file")
        })?;
        if avail.is_empty() {
            return Ok(total);
        }
        let (done, used) = match avail.iter().position(|&b| b == b'\n') {
            Some(pos) => (true, pos + 1),
            None => (false, avail.len()),
        };
        total = total.saturating_add(used);
        if total > FREQ_MAX_LINE_BYTES {
            return Err(AppError::new(
                "INVALID_SCIENTIFIC_DATA",
                "Invalid or incomplete scientific data",
                StatusCode::UNPROCESSABLE_ENTITY,
            ));
        }
        let s = String::from_utf8_lossy(&avail[..used]);
        buf.push_str(&s);
        reader.consume(used);
        if done {
            return Ok(total);
        }
    }
}

pub fn frequencies_json(
    security: &WorkspaceSecurity,
    settings: &Settings,
    raw_path: &str,
    force: bool,
    cancel: Option<&CancelToken>,
) -> AppResult<Value> {
    if !settings.viewer.ase.enabled {
        return Err(AppError::bad_request(
            "ASE_VIEWER_DISABLED",
            "ASE structure preview is disabled",
        ));
    }
    let path = security.resolve_path_with_symlink(Some(raw_path), false)?;
    let meta = fs::symlink_metadata(&path)
        .map_err(|_| AppError::not_found("FILE_NOT_FOUND", "Structure file not found"))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(AppError::bad_request(
            "NOT_A_FILE",
            format!("Path is not a file: {}", path.display()),
        ));
    }
    let _ = check_size_limit(&path, settings, force)?;
    let max_atoms = settings.viewer.ase.max_atoms;

    let file = fs::File::open(&path)
        .map_err(|_| AppError::bad_request("FILE_READ_FAILED", "Cannot read preview file"))?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    let mut line_count = 0usize;

    let mut species: Vec<String> = Vec::new();
    let mut potentials: Vec<String> = Vec::new();
    let mut symbols: Vec<String> = Vec::new();
    let mut count: Option<usize> = None;
    let mut cell: Option<Vec<[f64; 3]>> = None;
    let mut modes: BTreeMap<usize, Value> = BTreeMap::new();
    let mut current_idx: Option<usize> = None;
    let mut current_meta: Option<(usize, bool, f64, f64, f64)> = None;
    let mut positions: Vec<[f64; 3]> = Vec::new();
    let mut vectors: Vec<[f64; 3]> = Vec::new();
    let mut reading_vectors = false;
    let mut total_rows = 0usize;

    let finish_mode = |modes: &mut BTreeMap<usize, Value>,
                       current_idx: &mut Option<usize>,
                       current_meta: &mut Option<(usize, bool, f64, f64, f64)>,
                       positions: &mut Vec<[f64; 3]>,
                       vectors: &mut Vec<[f64; 3]>,
                       count: Option<usize>| {
        if let (Some(idx), Some((mi, imag, thz, cm, mev))) = (*current_idx, *current_meta)
            && !vectors.is_empty()
            && (count.is_none() || count == Some(vectors.len()))
        {
            modes.insert(
                idx,
                json!({
                    "index": mi,
                    "imaginary": imag,
                    "thz": thz,
                    "cm": cm,
                    "mev": mev,
                    "positions": std::mem::take(positions),
                    "vectors": std::mem::take(vectors),
                }),
            );
        } else {
            positions.clear();
            vectors.clear();
        }
        *current_idx = None;
        *current_meta = None;
    };

    loop {
        if line_count % 1024 == 0
            && let Some(tok) = cancel
            && tok.is_cancelled()
        {
            return Err(request_cancelled_error());
        }
        if read_bounded_line(&mut reader, &mut line)? == 0 {
            break;
        }
        line_count += 1;

        if line.contains("POTCAR:") {
            potentials.push(parse_outcar_potcar_symbol(&line).unwrap_or_else(|| "X".to_string()));
        } else if line.contains("VRHFIN") && line.contains('=') {
            if let Some((_, rhs)) = line.split_once('=') {
                let label = rhs.split(':').next().unwrap_or("").trim();
                species.push(parse_outcar_symbol(label));
            }
        } else if line.contains("ions per type") && line.contains('=') {
            let Some((_, rhs)) = line.split_once('=') else {
                continue;
            };
            let mut counts = Vec::new();
            let mut sum = 0usize;
            for tok in rhs.split_whitespace() {
                let c: i64 = tok.parse().map_err(|_| {
                    AppError::new(
                        "INVALID_SCIENTIFIC_DATA",
                        "Invalid or incomplete scientific data",
                        StatusCode::UNPROCESSABLE_ENTITY,
                    )
                })?;
                if c < 0 {
                    return Err(AppError::new(
                        "INVALID_SCIENTIFIC_DATA",
                        "Invalid or incomplete scientific data",
                        StatusCode::UNPROCESSABLE_ENTITY,
                    ));
                }
                sum = sum.saturating_add(c as usize);
                counts.push(c as usize);
            }
            if sum > max_atoms {
                return Err(max_atoms_error(sum, max_atoms));
            }
            count = Some(sum);
            let names = if species.len() >= counts.len() {
                &species
            } else {
                &potentials
            };
            if names.len() >= counts.len() {
                symbols.clear();
                let start = names.len() - counts.len();
                for (name, c) in names[start..].iter().zip(counts.iter()) {
                    for _ in 0..*c {
                        symbols.push(name.clone());
                    }
                }
            }
        } else if line.contains("NIONS")
            && let Some(pos) = line.find("NIONS")
            && let Some(eq_pos) = line[pos..].find('=')
            && let Some(tok) = line[pos + eq_pos + 1..].split_whitespace().next()
            && let Ok(n) = tok.parse::<usize>()
        {
            if n > max_atoms {
                return Err(max_atoms_error(n, max_atoms));
            }
            count = Some(n);
        } else if line.contains("direct lattice vectors") {
            let mut rows = Vec::with_capacity(3);
            let mut tmp = String::new();
            for _ in 0..3 {
                if read_bounded_line(&mut reader, &mut tmp)? == 0 {
                    break;
                }
                line_count += 1;
                let vals: Vec<f64> = tmp
                    .split_whitespace()
                    .take(3)
                    .filter_map(parse_sci_f64)
                    .collect();
                if vals.len() == 3 {
                    rows.push([vals[0], vals[1], vals[2]]);
                }
            }
            if rows.len() == 3 {
                cell = Some(rows);
            }
        } else if let Some((index, imaginary, thz, cm, mev)) = parse_outcar_mode_header(&line) {
            finish_mode(
                &mut modes,
                &mut current_idx,
                &mut current_meta,
                &mut positions,
                &mut vectors,
                count,
            );
            if index == 1 {
                modes.clear();
            }
            if index > FREQ_MAX_MODES || modes.len() > FREQ_MAX_MODES {
                return Err(AppError::payload_too_large(
                    "TOO_MANY_MODES",
                    "Too many vibrational modes for preview",
                ));
            }
            current_idx = Some(index);
            current_meta = Some((index, imaginary, thz, cm, mev));
            modes.insert(
                index,
                json!({
                    "index": index,
                    "imaginary": imaginary,
                    "thz": thz,
                    "cm": cm,
                    "mev": mev,
                }),
            );
            reading_vectors = false;
        } else if current_idx.is_some() && line.contains("dx") && line.contains("dz") {
            reading_vectors = true;
        } else if reading_vectors {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() != 6 {
                reading_vectors = false;
                continue;
            }
            let mut vals = [0.0f64; 6];
            let mut ok = true;
            for (k, tok) in cols.iter().enumerate() {
                if let Some(v) = parse_sci_f64(tok) {
                    vals[k] = v;
                } else {
                    ok = false;
                    break;
                }
            }
            if !ok {
                reading_vectors = false;
                continue;
            }
            total_rows += 1;
            if total_rows > FREQ_MAX_VECTOR_ROWS || vectors.len() >= max_atoms {
                return Err(AppError::payload_too_large(
                    "TOO_MANY_VECTORS",
                    "Vibrational eigenvector data exceeds preview limit",
                ));
            }
            positions.push([vals[0], vals[1], vals[2]]);
            vectors.push([vals[3], vals[4], vals[5]]);
            if count == Some(vectors.len()) {
                reading_vectors = false;
            }
        }
    }

    finish_mode(
        &mut modes,
        &mut current_idx,
        &mut current_meta,
        &mut positions,
        &mut vectors,
        count,
    );

    Ok(json!({
        "modes": modes.into_values().collect::<Vec<Value>>(),
        "symbols": symbols,
        "cell": cell,
    }))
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

fn validate_fragment_request(req: &AseFragmentRequest) -> AppResult<()> {
    if !matches!(
        req.mode.as_str(),
        "connected" | "same_formula" | "within_radius" | "whole_molecule_wrap"
    ) {
        return Err(AppError::bad_request(
            "INVALID_FRAGMENT_MODE",
            format!("Unsupported fragment query mode: {}", req.mode),
        ));
    }
    if !(req.bond_scale.is_finite() && (0.4..=3.0).contains(&req.bond_scale)) {
        return Err(AppError::bad_request(
            "INVALID_BOND_SCALE",
            "bond_scale must be between 0.4 and 3.0",
        ));
    }
    if let Some(r) = req.radius
        && !(r.is_finite() && r > 0.0 && r <= 50.0)
    {
        return Err(AppError::bad_request(
            "INVALID_FRAGMENT_RADIUS",
            "Radius must be greater than 0 and at most 50.0",
        ));
    }
    if req.mode == "within_radius" && req.radius.is_none() {
        return Err(AppError::bad_request(
            "INVALID_FRAGMENT_RADIUS",
            "Radius must be greater than 0 for within_radius mode",
        ));
    }
    Ok(())
}

fn validate_dynamic_display_request(req: &AseDynamicDisplayRequest) -> AppResult<()> {
    if !(req.bond_scale.is_finite() && (0.4..=3.0).contains(&req.bond_scale)) {
        return Err(AppError::bad_request(
            "INVALID_BOND_SCALE",
            "bond_scale must be between 0.4 and 3.0",
        ));
    }
    if !matches!(
        req.default_style.as_str(),
        "stick" | "sphere" | "line" | "dim" | "hidden"
    ) {
        return Err(AppError::bad_request(
            "INVALID_DYNAMIC_DISPLAY_RULE",
            format!("Unsupported default_style: {}", req.default_style),
        ));
    }
    for rule in &req.rules {
        if !matches!(
            rule.rule_type.as_str(),
            "formula" | "shell" | "coordination" | "slice" | "minority" | "element_fixed"
        ) {
            return Err(AppError::bad_request(
                "INVALID_DYNAMIC_DISPLAY_RULE",
                format!("Unsupported rule type: {}", rule.rule_type),
            ));
        }
        if !matches!(
            rule.style.as_str(),
            "stick" | "sphere" | "line" | "dim" | "hidden"
        ) {
            return Err(AppError::bad_request(
                "INVALID_DYNAMIC_DISPLAY_RULE",
                format!("Unsupported rule style: {}", rule.style),
            ));
        }
        if !matches!(rule.anchor_type.as_str(), "atoms" | "elements") {
            return Err(AppError::bad_request(
                "INVALID_DYNAMIC_DISPLAY_RULE",
                format!("Unsupported anchor_type: {}", rule.anchor_type),
            ));
        }
        if !(rule.radius.is_finite() && rule.radius > 0.0 && rule.radius <= 50.0) {
            return Err(AppError::bad_request(
                "INVALID_DYNAMIC_DISPLAY_RULE",
                "Rule radius must be in (0, 50.0]",
            ));
        }
        if !matches!(rule.operator.as_str(), "eq" | "ne" | "lt" | "le" | "gt" | "ge") {
            return Err(AppError::bad_request(
                "INVALID_DYNAMIC_DISPLAY_RULE",
                format!("Unsupported operator: {}", rule.operator),
            ));
        }
        if rule.count > 32 {
            return Err(AppError::bad_request(
                "INVALID_DYNAMIC_DISPLAY_RULE",
                "Rule count must be between 0 and 32",
            ));
        }
        if !matches!(rule.axis.as_str(), "x" | "y" | "z") {
            return Err(AppError::bad_request(
                "INVALID_DYNAMIC_DISPLAY_RULE",
                format!("Unsupported slice axis: {}", rule.axis),
            ));
        }
        if !(rule.max_fraction.is_finite() && rule.max_fraction > 0.0 && rule.max_fraction <= 1.0) {
            return Err(AppError::bad_request(
                "INVALID_DYNAMIC_DISPLAY_RULE",
                "Rule max_fraction must be in (0, 1.0]",
            ));
        }
    }
    Ok(())
}

pub fn query_fragments(
    security: &WorkspaceSecurity,
    settings: &Settings,
    req: &AseFragmentRequest,
    cancel: Option<&CancelToken>,
) -> AppResult<AseFragmentResponse> {
    validate_fragment_request(req)?;
    let (_, reader, _) = open_reader(
        security,
        settings,
        &req.path,
        req.format.as_deref(),
        req.force,
        cancel,
    )?;
    if req.frame_index >= reader.len() {
        return Err(frame_out_of_range_error(req.frame_index, reader.len()));
    }
    let frame = reader.read_frame(req.frame_index)?;
    let n = frame.n_atoms();
    check_atoms_limit(n, settings)?;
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
            // Match Python structure_service.py: whole_molecule_wrap returns atom_indices=[].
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
    validate_dynamic_display_request(req)?;
    let (_, reader, _) = open_reader(
        security,
        settings,
        &req.path,
        req.format.as_deref(),
        req.force,
        cancel,
    )?;
    if req.frame_index >= reader.len() {
        return Err(frame_out_of_range_error(req.frame_index, reader.len()));
    }
    let frame = reader.read_frame(req.frame_index)?;
    let n = frame.n_atoms();
    check_atoms_limit(n, settings)?;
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

#[cfg(test)]
mod tests {
    use super::{
        checked_frame_indices, stream_warmup_chunk_count, StreamFrameCursor,
        STREAM_WARMUP_TARGET_BYTES,
    };

    #[test]
    fn checked_frame_indices_rejects_i32_overflow() {
        assert_eq!(checked_frame_indices(&[0, 4, i32::MAX as usize]).unwrap(), vec![0, 4, i32::MAX]);
        if usize::BITS > 32 {
            let overflow = (i32::MAX as usize) + 1;
            let err = checked_frame_indices(&[0, overflow]).unwrap_err();
            assert_eq!(err.code, "INVALID_FRAME_RANGE");
        }
    }

    #[test]
    fn stream_warmup_chunk_count_scales_with_atom_count() {
        assert_eq!(stream_warmup_chunk_count(None, 256), 256);
        assert_eq!(stream_warmup_chunk_count(Some(0), 256), 256);
        // Small systems stay at the normal chunk size.
        assert_eq!(stream_warmup_chunk_count(Some(50), 256), 256);
        // Large systems cap chunk zero near STREAM_WARMUP_TARGET_BYTES (~768 KiB).
        let warmup_2592 = stream_warmup_chunk_count(Some(2592), 178);
        assert_eq!(warmup_2592, STREAM_WARMUP_TARGET_BYTES / (2592 * 12 + 256));
        assert!(warmup_2592 >= 1 && warmup_2592 < 178);
        // Never exceed caller's normal chunk size.
        assert_eq!(stream_warmup_chunk_count(Some(2592), 10), 10);
        // Very large frames still emit at least 1 frame.
        assert_eq!(stream_warmup_chunk_count(Some(100_000), 4), 1);
    }

    #[test]
    fn stream_frame_cursor_includes_final_frame_for_sparse_streams() {
        // 1000 frames, stride 4: 0, 4, ..., 996 plus final frame 999 = 251 frames.
        let mut cursor = StreamFrameCursor::new(1000, 0, 4, None);
        assert_eq!(cursor.remaining(), 251);
        let chunk = cursor.next_chunk(256);
        assert_eq!(chunk.len(), 251);
        assert_eq!(chunk[0], 0);
        assert_eq!(chunk[249], 996);
        assert_eq!(chunk[250], 999);
        assert_eq!(cursor.remaining(), 0);

        // Exact chunk boundary before final frame: chunk 0 emits 250 stepped frames,
        // chunk 1 emits the trailing final frame 999.
        let mut split = StreamFrameCursor::new(1000, 0, 4, None);
        let c0 = split.next_chunk(250);
        assert_eq!(c0.len(), 250);
        assert_eq!(*c0.last().unwrap(), 996);
        assert_eq!(split.remaining(), 1);
        let c1 = split.next_chunk(250);
        assert_eq!(c1, vec![999]);
        assert_eq!(split.remaining(), 0);

        // Final frame already landed on stride (1001 frames, stride 4 -> ends at 1000): no duplicate.
        let mut exact = StreamFrameCursor::new(1001, 0, 4, None);
        assert_eq!(exact.remaining(), 251);
        let all = exact.next_chunk(300);
        assert_eq!(all.len(), 251);
        assert_eq!(all[249], 996);
        assert_eq!(all[250], 1000);

        // Bounded count caps emitted frames without appending unrelated final frame.
        let mut bounded = StreamFrameCursor::new(1000, 0, 4, Some(3));
        assert_eq!(bounded.remaining(), 3);
        assert_eq!(bounded.next_chunk(10), vec![0, 4, 8]);
        assert_eq!(bounded.remaining(), 0);

        // Empty / out-of-range starts produce zero frames.
        let mut oob = StreamFrameCursor::new(10, 10, 4, None);
        assert_eq!(oob.remaining(), 0);
        assert!(oob.next_chunk(10).is_empty());
    }
}
