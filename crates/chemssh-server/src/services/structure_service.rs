use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use strucio_core::{
    detect_format, is_nonzero_cell, symbol_for_number, AnyReader, CancelToken, FormatKind, Frame,
    Constraint, FrameBatchF32, Volume,
};
use strucio_wire::{Cwb1Meta, PositionCodec, encode_cwb1_variable};

use crate::services::cwb1_qdelta::encode_cwb1_adaptive;

use crate::config::Settings;
use crate::error::{AppError, AppResult};
use crate::file_types::{detect_structure_kind, grid_format, is_flashtraj_dir};
use crate::security::WorkspaceSecurity;
use crate::services::flashtraj::FlashTrajReader;

pub enum StructureReader {
    Strucio(AnyReader, Option<VaspConstraintSources>),
    FlashTraj(FlashTrajReader),
}

impl StructureReader {
    pub fn format(&self) -> FormatKind {
        match self {
            Self::Strucio(r, _) => r.format(),
            Self::FlashTraj(r) => r.format(),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Strucio(r, _) => r.len(),
            Self::FlashTraj(r) => r.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn report(&self) -> Option<&strucio_core::ScanReport> {
        match self {
            Self::Strucio(r, _) => r.report(),
            Self::FlashTraj(r) => r.report(),
        }
    }

    pub fn volume(&self) -> Option<&Volume> {
        match self {
            Self::Strucio(r, _) => r.volume(),
            Self::FlashTraj(_) => None,
        }
    }

    pub fn read_batch_f32(&self, indices: &[usize]) -> AppResult<Option<FrameBatchF32>> {
        match self {
            Self::Strucio(r, _) => Ok(r.read_batch_f32(indices)?),
            Self::FlashTraj(r) => Ok(Some(r.read_batch_f32(indices)?)),
        }
    }

    pub fn read_frame(&self, idx: usize) -> AppResult<Frame> {
        match self {
            Self::Strucio(r, sources) => {
                let mut frame = r.read_frame(idx)?;
                if let Some(sources) = sources {
                    sources.apply(&mut frame);
                }
                Ok(frame)
            },
            Self::FlashTraj(r) => r.read_frame(idx),
        }
    }

    /// Returns an exact atom count only for formats that guarantee fixed topology across all
    /// frames, avoiding an extra frame decode before chunk sizing.
    pub fn n_atoms_hint(&self) -> Option<usize> {
        match self {
            Self::Strucio(..) => None,
            Self::FlashTraj(r) => Some(r.n_atoms()),
        }
    }

    pub fn read_frame_for_preview(&self, idx: usize) -> AppResult<(Frame, Option<f64>)> {
        match self {
            Self::Strucio(..) => {
                let frame = self.read_frame(idx)?;
                let fmax = frame.fmax(true).filter(|v| v.is_finite());
                Ok((frame, fmax))
            }
            Self::FlashTraj(r) => r.read_frame_for_preview(idx),
        }
    }

    pub fn energies(&self) -> AppResult<Vec<Option<f64>>> {
        match self {
            Self::Strucio(r, _) => Ok(r.energies()?),
            Self::FlashTraj(r) => Ok(r.energies()),
        }
    }

    pub fn fmax_all(&self, compute_missing: bool, cancel: Option<&CancelToken>) -> AppResult<Vec<Option<f64>>> {
        match self {
            Self::Strucio(_, Some(_)) => {
                let mut out = Vec::with_capacity(self.len());
                for index in 0..self.len() {
                    if cancel.is_some_and(CancelToken::is_cancelled) {
                        return Err(request_cancelled_error());
                    }
                    out.push(self.read_frame(index)?.fmax(compute_missing));
                }
                Ok(out)
            }
            Self::Strucio(r, None) => Ok(r.fmax_all(compute_missing, cancel)?),
            Self::FlashTraj(r) => Ok(r.fmax_all_with_cancel(cancel)),
        }
    }

    fn vasp_constraint_warning(&self, frame: &Frame) -> Option<&'static str> {
        match self {
            Self::Strucio(_, Some(sources)) if frame.constraints.is_empty() =>
                sources.missing_warning(frame),
            _ => None,
        }
    }

    pub fn preferred_chunk_frames(&self, default_chunk: usize) -> Option<usize> {
        match self {
            Self::Strucio(..) => None,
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

#[derive(Debug, Default)]
pub struct VaspConstraintSources {
    candidates: Vec<(Vec<i32>, Vec<Constraint>)>,
    found_sidecar: bool,
}

impl VaspConstraintSources {
    fn compatible(&self, frame: &Frame) -> Option<&[Constraint]> {
        self.candidates.iter().find_map(|(species, constraints)| {
            (species == &frame.numbers).then_some(constraints.as_slice())
        })
    }

    pub(crate) fn apply(&self, frame: &mut Frame) {
        if frame.constraints.is_empty() {
            if let Some(constraints) = self.compatible(frame) {
                frame.constraints = constraints.to_vec();
            }
        }
    }

    fn missing_warning(&self, frame: &Frame) -> Option<&'static str> {
        if self.compatible(frame).is_some() {
            None
        } else if self.found_sidecar {
            Some("vasp_outcar_constraints_unreadable: No readable CONTCAR/POSCAR has matching atomic order; Fmax includes all atoms.")
        } else {
            Some("vasp_outcar_constraints_missing: CONTCAR/POSCAR not found; Fmax includes all atoms.")
        }
    }
}

const VASP_CONSTRAINT_FILES: [&str; 2] = ["CONTCAR", "POSCAR"];

pub(crate) fn read_vasp_constraint_sources(
    security: &WorkspaceSecurity,
    path: &Path,
) -> VaspConstraintSources {
    const MAX_VASP_SIDECAR_BYTES: u64 = 64 * 1024 * 1024;
    let mut sources = VaspConstraintSources::default();
    let Some(parent) = path.parent() else { return sources; };
    for name in VASP_CONSTRAINT_FILES {
        let candidate = parent.join(name);
        sources.found_sidecar |= fs::symlink_metadata(&candidate).is_ok();
        let Some(raw) = candidate.to_str() else { continue; };
        let Ok(resolved) = security.resolve_path(Some(raw)) else { continue; };
        let Ok(meta) = fs::metadata(&resolved) else { continue; };
        if !meta.is_file() || meta.len() > MAX_VASP_SIDECAR_BYTES {
            continue;
        }
        let mut bytes = Vec::new();
        let Ok(file) = fs::File::open(resolved) else { continue; };
        if file.take(MAX_VASP_SIDECAR_BYTES + 1).read_to_end(&mut bytes).is_err()
            || bytes.len() as u64 > MAX_VASP_SIDECAR_BYTES {
            continue;
        }
        if let Ok(frame) = strucio_core::formats::poscar::parse_bytes(&bytes) {
            sources.candidates.push((frame.numbers, frame.constraints));
        }
    }
    sources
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
    #[serde(default)]
    pub atom_indices: Vec<usize>,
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

#[derive(Debug, Clone, Deserialize)]
pub struct AseDynamicDisplayBatchRequest {
    pub path: String,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub force: bool,
    pub frame_indices: Vec<usize>,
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
pub struct AseDynamicDisplayBatchResponse {
    pub frames: Vec<AseDynamicDisplayResponse>,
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
    if requested == 0 {
        return Err(AppError::bad_request("INVALID_FRAME_RANGE", "Chunk count must be greater than 0"));
    }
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

const MAX_CACHED_FRAGMENT_GRAPHS: usize = 64;
const MAX_DYNAMIC_DISPLAY_BATCH_FRAMES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
struct FragmentGraphKey {
    reader_key: ReaderCacheKey,
    frame_index: usize,
    bond_scale_bits: u64,
    use_pbc: bool,
}

struct FragmentGraph {
    adj: Vec<Vec<usize>>,
    comps: Vec<Vec<usize>>,
    comp_id: Vec<usize>,
    comp_formulas: Vec<String>,
    formula_counts: HashMap<String, usize>,
    available_formulas: Vec<String>,
}

struct FragmentGraphCache {
    order: VecDeque<(FragmentGraphKey, Arc<FragmentGraph>)>,
}

impl FragmentGraphCache {
    fn new() -> Self {
        Self {
            order: VecDeque::with_capacity(MAX_CACHED_FRAGMENT_GRAPHS),
        }
    }

    fn get(&mut self, key: &FragmentGraphKey) -> Option<Arc<FragmentGraph>> {
        let pos = self.order.iter().position(|(k, _)| k == key)?;
        let entry = self.order.remove(pos)?;
        let graph = Arc::clone(&entry.1);
        self.order.push_back(entry);
        Some(graph)
    }

    fn insert(&mut self, key: FragmentGraphKey, graph: Arc<FragmentGraph>) {
        if let Some(pos) = self.order.iter().position(|(k, _)| k == &key) {
            self.order.remove(pos);
        }
        if self.order.len() >= MAX_CACHED_FRAGMENT_GRAPHS {
            self.order.pop_front();
        }
        self.order.push_back((key, graph));
    }
}

fn fragment_graph_cache() -> &'static Mutex<FragmentGraphCache> {
    static CACHE: OnceLock<Mutex<FragmentGraphCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(FragmentGraphCache::new()))
}

fn build_fragment_graph(frame: &Frame, bond_scale: f64, use_pbc: bool) -> FragmentGraph {
    let adj = build_adjacency(frame, bond_scale, use_pbc);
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
    FragmentGraph {
        adj,
        comps,
        comp_id,
        comp_formulas,
        formula_counts,
        available_formulas,
    }
}

fn make_fragment_graph_key(
    reader_key: &ReaderCacheKey,
    frame_index: usize,
    bond_scale: f64,
    use_pbc: bool,
) -> FragmentGraphKey {
    FragmentGraphKey {
        reader_key: reader_key.clone(),
        frame_index,
        bond_scale_bits: bond_scale.clamp(0.4, 3.0).to_bits(),
        use_pbc,
    }
}

fn peek_cached_fragment_graph(
    reader_key: Option<&ReaderCacheKey>,
    frame_index: usize,
    bond_scale: f64,
    use_pbc: bool,
) -> Option<Arc<FragmentGraph>> {
    let rk = reader_key?;
    let key = make_fragment_graph_key(rk, frame_index, bond_scale, use_pbc);
    fragment_graph_cache()
        .lock()
        .ok()
        .and_then(|mut guard| guard.get(&key))
}

fn get_or_build_fragment_graph(
    reader_key: Option<&ReaderCacheKey>,
    frame_index: usize,
    frame: &Frame,
    bond_scale: f64,
    use_pbc: bool,
) -> Arc<FragmentGraph> {
    if let Some(cached) = peek_cached_fragment_graph(reader_key, frame_index, bond_scale, use_pbc) {
        return cached;
    }
    let graph = Arc::new(build_fragment_graph(frame, bond_scale, use_pbc));
    if let Some(rk) = reader_key
        && let Ok(mut guard) = fragment_graph_cache().lock()
    {
        guard.insert(
            make_fragment_graph_key(rk, frame_index, bond_scale, use_pbc),
            Arc::clone(&graph),
        );
    }
    graph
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
    security: &WorkspaceSecurity,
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
        let mut sidecars = DefaultHasher::new();
        if matches!(format, Some(FormatKind::Outcar | FormatKind::Xdatcar)) {
            for name in VASP_CONSTRAINT_FILES {
                let sibling = path.with_file_name(name);
                let permitted = sibling.to_str().and_then(|raw| security.resolve_path(Some(raw)).ok());
                permitted.hash(&mut sidecars);
                permitted.as_deref().and_then(file_sig).hash(&mut sidecars);
            }
        }
        if format == Some(FormatKind::AseDb) {
            let mut name = path.as_os_str().to_owned();
            name.push("-wal");
            file_sig(Path::new(&name)).hash(&mut sidecars);
        }
        Some(ReaderCacheKey {
            path: path.to_path_buf(),
            format,
            size,
            mtime_ns,
            extra: (sidecars.finish(), 0, 0),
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
    let (path, reader, overridden, _) =
        open_reader_with_key(security, settings, raw_path, format_hint, force, cancel)?;
    Ok((path, reader, overridden))
}

fn open_reader_with_key(
    security: &WorkspaceSecurity,
    settings: &Settings,
    raw_path: &str,
    format_hint: Option<&str>,
    force: bool,
    cancel: Option<&CancelToken>,
) -> AppResult<(std::path::PathBuf, Arc<StructureReader>, bool, Option<ReaderCacheKey>)> {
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
            security,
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
            return Ok((path, cached, false, key));
        }
        let reader = Arc::new(StructureReader::FlashTraj(FlashTrajReader::open(
            &path,
            cache_chunks,
            cache_max_mb,
            settings.viewer.ase.flashtraj_num_threads,
        )?));
        check_frame_limit(&reader, settings)?;
        if let Some(ref k) = key
            && let Ok(mut guard) = reader_cache().lock()
        {
            guard.insert(k.clone(), Arc::clone(&reader));
        }
        return Ok((path, reader, false, key));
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
    let hint = parse_format_hint(format_hint).or_else(|| {
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        detect_structure_kind(name).and_then(|k| parse_format_hint(Some(k)))
    });
    let detected = hint.or_else(|| detect_format(&path));
    let overridden = if matches!(detected, Some(FormatKind::AseTraj | FormatKind::AseDb)) {
        false
    } else {
        check_size_limit(&path, settings, force)?
    };
    // Skip caching volumetric grids (cube/CHGCAR) so huge voxel buffers are not pinned in RAM.
    let cacheable = !matches!(detected, Some(FormatKind::Cube | FormatKind::Chgcar));
    let key = cacheable
        .then(|| make_reader_cache_key(security, &path, detected, false, 0, 0))
        .flatten();
    if let Some(ref k) = key
        && let Ok(mut guard) = reader_cache().lock()
        && let Some(cached) = guard.get(k)
    {
        check_frame_limit(&cached, settings)?;
        return Ok((path, cached, overridden, key));
    }
    let inner = AnyReader::open(&path, detected, cancel)?;
    let vasp_constraints = matches!(inner.format(), FormatKind::Outcar | FormatKind::Xdatcar)
        .then(|| read_vasp_constraint_sources(security, &path));
    let reader = Arc::new(StructureReader::Strucio(inner, vasp_constraints));
    check_frame_limit(&reader, settings)?;
    let returned_key = if cacheable
        && !matches!(reader.format(), FormatKind::Cube | FormatKind::Chgcar)
    {
        if let Some(ref k) = key
            && let Ok(mut guard) = reader_cache().lock()
        {
            guard.insert(k.clone(), Arc::clone(&reader));
        }
        key
    } else {
        None
    };
    Ok((path, reader, overridden, returned_key))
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
    let (file_incomplete, scan_completed, mut warnings) = match reader.report() {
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
    frame_dto.fmax = preview_fmax;
    if let Some(warning) = reader.vasp_constraint_warning(&first) {
        warnings.push(warning.to_owned());
    }
    // A few sampled frames are not proof that an indexed trajectory is uniform.
    // Binary chunk encoders still verify each chunk and use their compact fast path
    // when they can establish uniformity.
    let topology_stable = n_frames <= 1 || matches!(reader.format(), FormatKind::FlashTraj);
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

fn build_metric_series(values: &[Option<f64>], cap: usize) -> Option<AseMetricsPointSeries> {
    let finite = values.iter().enumerate().filter_map(|(index, value)| {
        value.filter(|v| v.is_finite()).map(|v| (index, v))
    });
    let first = finite.clone().next()?;
    let last = finite.clone().next_back().expect("at least one finite value");
    let min = finite.clone().min_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
    let max = finite.clone().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
    let points = if finite.clone().count() <= cap {
        finite.collect::<Vec<_>>()
    } else {
        // Reserve four slots for the endpoints and global extrema, and retain
        // two observations per bucket to preserve local spikes and valleys.
        let buckets = (cap.saturating_sub(4) / 2).max(1);
        let step = values.len().div_ceil(buckets).max(1);
        let mut samples = vec![first, last, min, max];
        for (bucket, chunk) in values.chunks(step).enumerate() {
            let finite_bucket = chunk.iter().enumerate().filter_map(|(index, value)| {
                value.filter(|v| v.is_finite()).map(|v| (bucket * step + index, v))
            });
            if let Some(low) = finite_bucket.clone().min_by(|a, b| a.1.total_cmp(&b.1)) {
                samples.push(low);
            }
            if let Some(high) = finite_bucket.max_by(|a, b| a.1.total_cmp(&b.1)) {
                samples.push(high);
            }
        }
        samples.sort_unstable_by_key(|&(i, _)| i);
        samples.dedup_by_key(|(i, _)| *i);
        samples
    };
    let (indices, values) = points.into_iter().unzip();
    Some(AseMetricsPointSeries {
        indices,
        values,
        min_frame: Some(min.0),
        min_value: Some(min.1),
        max_frame: Some(max.0),
        max_value: Some(max.1),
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

    let energies = reader.energies()?;
    let fmax_vals = reader.fmax_all(true, cancel)?;
    let energy = build_metric_series(&energies, cap);
    let fmax = build_metric_series(&fmax_vals, cap);
    let sampled = [(&energy, &energies), (&fmax, &fmax_vals)].iter().any(|(series, values)| {
        series.as_ref().is_some_and(|series| {
            series.indices.len() < values.iter().filter(|value| value.is_some_and(f64::is_finite)).count()
        })
    });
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
    let (frame, fmax) = reader.read_frame_for_preview(frame_index)?;
    check_atoms_limit(frame.n_atoms(), settings)?;
    let mut dto = frame_to_dto(&frame, frame_index, true, settings.viewer.ase.json_round_digits);
    dto.fmax = fmax;
    Ok(dto)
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
    let max_bytes = chunk_budget_bytes(settings);
    let mut estimated_bytes = 0usize;
    while idx < total && frames.len() < limit {
        if let Some(tok) = cancel
            && tok.is_cancelled()
        {
            return Err(request_cancelled_error());
        }
        let (frame, fmax) = reader.read_frame_for_preview(idx)?;
        check_atoms_limit(frame.n_atoms(), settings)?;
        let next_bytes = estimated_bytes.saturating_add(estimated_frame_bytes(frame.n_atoms(), 256));
        if !frames.is_empty() && next_bytes > max_bytes {
            break;
        }
        estimated_bytes = next_bytes;
        let mut dto = frame_to_dto(&frame, idx, true, digits);
        dto.fmax = fmax;
        frames.push(dto);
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

#[derive(Clone, Copy)]
pub struct BinaryChunkBudget {
    max_atoms: usize,
    max_bytes: usize,
}

fn chunk_budget_bytes(settings: &Settings) -> usize {
    settings.viewer.ase.max_chunk_size_mb.saturating_mul(1024 * 1024)
}

fn estimated_frame_bytes(atoms: usize, bytes_per_atom: usize) -> usize {
    atoms.saturating_mul(bytes_per_atom).saturating_add(256)
}

impl From<&Settings> for BinaryChunkBudget {
    fn from(settings: &Settings) -> Self {
        Self {
            max_atoms: settings.viewer.ase.max_atoms,
            max_bytes: chunk_budget_bytes(settings),
        }
    }
}

/// Encode the prefix that fits a chunk. Callers streaming a range must pass
/// the unconsumed suffix back on the next iteration.
pub fn encode_cwb1_indices(
    reader: &StructureReader,
    path: &Path,
    indices: &[usize],
    include_frame_indices: bool,
    codec: PositionCodec,
    budget: BinaryChunkBudget,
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
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(request_cancelled_error());
    }

    let mut first_frame = None;
    let first_atoms = match reader.n_atoms_hint() {
        Some(atoms) => atoms,
        None => {
            let frame = reader.read_frame(first_idx)?;
            let atoms = frame.n_atoms();
            first_frame = Some(frame);
            atoms
        }
    };
    if first_atoms > budget.max_atoms {
        return Err(max_atoms_error(first_atoms, budget.max_atoms));
    }

    // Fast batches use uniform topology. Check the first frame of this chunk
    // before allocating: its count may differ from the first frame of the stream.
    let packed_frame_bytes = estimated_frame_bytes(first_atoms, 24);
    let fast_cap = (budget.max_bytes / packed_frame_bytes).max(1);
    let indices = &indices[..indices.len().min(fast_cap)];
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let path_str = path.to_string_lossy();
    let fmt = format_display_name(reader.format());

    if let Some(batch) = reader.read_batch_f32(indices)? {
        let frame_indices = include_frame_indices.then(|| checked_frame_indices(indices)).transpose()?;
        let meta = Cwb1Meta {
            start: first_idx,
            n_frames_total: total,
            path: &path_str,
            name,
            format: fmt,
            frame_indices: frame_indices.as_deref(),
        };
        return Ok((encode_cwb1_adaptive(&batch, &meta, codec)?, indices.len()));
    }

    // Fallback frames may vary in atom count. Estimate both the retained
    // decoded coordinates and packed payload, keeping at least a single frame.
    let mut frames = Vec::with_capacity(indices.len());
    let mut estimated_bytes = 0usize;
    for &frame_idx in indices {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            return Err(request_cancelled_error());
        }
        let frame = if frame_idx == first_idx {
            match first_frame.take() {
                Some(frame) => frame,
                None => reader.read_frame(frame_idx)?,
            }
        } else {
            reader.read_frame(frame_idx)?
        };
        let atoms = frame.n_atoms();
        if atoms > budget.max_atoms {
            return Err(max_atoms_error(atoms, budget.max_atoms));
        }
        let next_bytes = estimated_bytes.saturating_add(estimated_frame_bytes(atoms, 64));
        if !frames.is_empty() && next_bytes > budget.max_bytes {
            break;
        }
        estimated_bytes = next_bytes;
        frames.push(frame);
    }
    let first = &frames[0];
    let uniform_topology = frames.iter().skip(1).all(|f| f.numbers == first.numbers && f.pbc == first.pbc);
    let frame_indices = include_frame_indices
        .then(|| checked_frame_indices(&indices[..frames.len()])).transpose()?;
    let meta = Cwb1Meta {
        start: first_idx,
        n_frames_total: total,
        path: &path_str,
        name,
        format: fmt,
        frame_indices: frame_indices.as_deref(),
    };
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
    budget: BinaryChunkBudget,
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
    encode_cwb1_indices(reader, path, &indices, step > 1, codec, budget, cancel)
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
        // The Cube reader also stores each cell vector as size × voxel
        // spacing. Its last nonperiodic sample is at (size - 1) / size.
        let denom = size as f64;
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

#[derive(Debug, Clone, Copy)]
struct PbcCell {
    /// Number of active periodic dimensions (1, 2, or 3).
    dim: usize,
    /// First `dim` entries are Minkowski-reduced periodic lattice vectors sorted by ascending length.
    basis: [[f64; 3]; 3],
    /// Orthonormal basis rows: `q[0..dim]` span the periodic subspace; `q[dim..3]` span its orthogonal complement.
    q: [[f64; 3]; 3],
    /// Upper-triangular QR factors: `basis[k] = sum_{j<=k} r[j][k] * q[j]` for `k < dim`, with `r[k][k] > 0`.
    r: [[f64; 3]; 3],
    /// Provable exact Babai Voronoi early-exit squared radius: `0.25 * (min_k r[k][k])^2`.
    babai_exact_sq_limit: f64,
    /// True when the reduced periodic basis is mutually orthogonal (includes all 1D lattices).
    is_basis_ortho: bool,
    /// Inverse of the full-rank row-major grid cell `[basis[0..dim], q[dim..3]]`.
    grid_inv: [f64; 9],
    /// Column L2 norms of `grid_inv` (= 1 / perpendicular height along each grid axis).
    grid_inv_col_norm: [f64; 3],
    /// Periodic flags aligned to the reduced grid axes (`[0 < dim, 1 < dim, 2 < dim]`).
    grid_pbc: [bool; 3],
}

#[inline]
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn norm_sq3(v: [f64; 3]) -> f64 {
    dot3(v, v)
}

#[inline]
fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn scale3(v: [f64; 3], s: f64) -> [f64; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
}

#[inline]
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn invert_cell_row_major(cell: &[f64; 9]) -> Option<[f64; 9]> {
    let m00 = cell[0];
    let m01 = cell[1];
    let m02 = cell[2];
    let m10 = cell[3];
    let m11 = cell[4];
    let m12 = cell[5];
    let m20 = cell[6];
    let m21 = cell[7];
    let m22 = cell[8];

    let c00 = m11 * m22 - m12 * m21;
    let c01 = m12 * m20 - m10 * m22;
    let c02 = m10 * m21 - m11 * m20;
    let det = m00 * c00 + m01 * c01 + m02 * c02;
    if !det.is_finite() || det.abs() <= 1e-12 {
        return None;
    }
    let inv_det = 1.0 / det;
    let inv = [
        c00 * inv_det,
        (m02 * m21 - m01 * m22) * inv_det,
        (m01 * m12 - m02 * m11) * inv_det,
        c01 * inv_det,
        (m00 * m22 - m02 * m20) * inv_det,
        (m02 * m10 - m00 * m12) * inv_det,
        c02 * inv_det,
        (m01 * m20 - m00 * m21) * inv_det,
        (m00 * m11 - m01 * m10) * inv_det,
    ];
    if inv.iter().all(|v| v.is_finite()) {
        Some(inv)
    } else {
        None
    }
}

#[inline]
fn multiply_row_mat(v: [f64; 3], mat: &[f64; 9]) -> [f64; 3] {
    [
        v[0] * mat[0] + v[1] * mat[3] + v[2] * mat[6],
        v[0] * mat[1] + v[1] * mat[4] + v[2] * mat[7],
        v[0] * mat[2] + v[1] * mat[5] + v[2] * mat[8],
    ]
}

fn reduce_lattice_2d(mut b0: [f64; 3], mut b1: [f64; 3]) -> Option<([f64; 3], [f64; 3])> {
    for _ in 0..128 {
        if norm_sq3(b1) < norm_sq3(b0) {
            std::mem::swap(&mut b0, &mut b1);
        }
        let d0 = norm_sq3(b0);
        if !d0.is_finite() || d0 <= 1e-24 {
            return None;
        }
        let q = (dot3(b0, b1) / d0).round();
        if q == 0.0 {
            break;
        }
        b1 = sub3(b1, scale3(b0, q));
    }
    if norm_sq3(b1) < norm_sq3(b0) {
        std::mem::swap(&mut b0, &mut b1);
    }
    if norm_sq3(cross3(b0, b1)) <= 1e-24 {
        return None;
    }
    Some((b0, b1))
}

fn reduce_lattice_3d(mut b: [[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let sort_basis = |b: &mut [[f64; 3]; 3]| {
        if norm_sq3(b[1]) < norm_sq3(b[0]) {
            b.swap(0, 1);
        }
        if norm_sq3(b[2]) < norm_sq3(b[1]) {
            b.swap(1, 2);
        }
        if norm_sq3(b[1]) < norm_sq3(b[0]) {
            b.swap(0, 1);
        }
    };
    for _ in 0..128 {
        sort_basis(&mut b);
        let mut changed = false;
        for i in 1..3 {
            for j in (0..i).rev() {
                let dj = norm_sq3(b[j]);
                if !dj.is_finite() || dj <= 1e-24 {
                    return None;
                }
                let q = (dot3(b[i], b[j]) / dj).round();
                if q != 0.0 {
                    b[i] = sub3(b[i], scale3(b[j], q));
                    changed = true;
                }
            }
        }
        let mut best_v = b[2];
        let mut best_ns = norm_sq3(best_v);
        for s0 in -1i32..=1 {
            for s1 in -1i32..=1 {
                if s0 == 0 && s1 == 0 {
                    continue;
                }
                let cand = [
                    b[2][0] + s0 as f64 * b[0][0] + s1 as f64 * b[1][0],
                    b[2][1] + s0 as f64 * b[0][1] + s1 as f64 * b[1][1],
                    b[2][2] + s0 as f64 * b[0][2] + s1 as f64 * b[1][2],
                ];
                let ns = norm_sq3(cand);
                if ns + 1e-12 * best_ns < best_ns {
                    best_v = cand;
                    best_ns = ns;
                    changed = true;
                }
            }
        }
        b[2] = best_v;
        if !changed {
            break;
        }
    }
    sort_basis(&mut b);
    let vol = dot3(b[0], cross3(b[1], b[2])).abs();
    if !vol.is_finite() || vol <= 1e-12 {
        return None;
    }
    Some(b)
}

impl PbcCell {
    fn from_frame(frame: &Frame, use_pbc: bool) -> Option<Self> {
        if !use_pbc || !frame.pbc.iter().any(|&p| p) {
            return None;
        }
        let raw_cell = frame.cell?;
        let raw_rows = [
            [raw_cell[0], raw_cell[1], raw_cell[2]],
            [raw_cell[3], raw_cell[4], raw_cell[5]],
            [raw_cell[6], raw_cell[7], raw_cell[8]],
        ];

        let mut active = [[0.0f64; 3]; 3];
        let mut dim = 0usize;
        for k in 0..3 {
            if frame.pbc[k] {
                let row = raw_rows[k];
                let ns = norm_sq3(row);
                if !row.iter().all(|v| v.is_finite()) || !ns.is_finite() || ns <= 1e-12 {
                    return None;
                }
                active[dim] = row;
                dim += 1;
            }
        }
        if dim == 0 {
            return None;
        }

        let mut basis = [[0.0f64; 3]; 3];
        match dim {
            1 => {
                basis[0] = active[0];
            }
            2 => {
                let (b0, b1) = reduce_lattice_2d(active[0], active[1])?;
                basis[0] = b0;
                basis[1] = b1;
            }
            3 => {
                basis = reduce_lattice_3d(active)?;
            }
            _ => return None,
        }

        // Thin Modified Gram-Schmidt QR of the `dim` periodic lattice vectors.
        let mut q = [[0.0f64; 3]; 3];
        let mut r = [[0.0f64; 3]; 3];
        for k in 0..dim {
            let mut v = basis[k];
            for j in 0..k {
                let proj = dot3(q[j], v);
                r[j][k] = proj;
                v = sub3(v, scale3(q[j], proj));
            }
            let nrm = norm_sq3(v).sqrt();
            if !nrm.is_finite() || nrm <= 1e-12 {
                return None;
            }
            r[k][k] = nrm;
            q[k] = scale3(v, 1.0 / nrm);
        }

        // Complete `q[dim..3]` with orthonormal vectors orthogonal to the periodic subspace.
        if dim == 1 {
            let candidates = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
            let mut best_e = candidates[0];
            let mut best_dot = dot3(q[0], candidates[0]).abs();
            for &cand in &candidates[1..] {
                let d = dot3(q[0], cand).abs();
                if d < best_dot {
                    best_dot = d;
                    best_e = cand;
                }
            }
            let u1 = sub3(best_e, scale3(q[0], dot3(q[0], best_e)));
            let u1_nrm = norm_sq3(u1).sqrt();
            if !u1_nrm.is_finite() || u1_nrm <= 1e-12 {
                return None;
            }
            q[1] = scale3(u1, 1.0 / u1_nrm);
            let u2 = cross3(q[0], q[1]);
            let u2_nrm = norm_sq3(u2).sqrt();
            if !u2_nrm.is_finite() || u2_nrm <= 1e-12 {
                return None;
            }
            q[2] = scale3(u2, 1.0 / u2_nrm);
        } else if dim == 2 {
            let u2 = cross3(q[0], q[1]);
            let u2_nrm = norm_sq3(u2).sqrt();
            if !u2_nrm.is_finite() || u2_nrm <= 1e-12 {
                return None;
            }
            q[2] = scale3(u2, 1.0 / u2_nrm);
        }

        let mut grid_rows = [[0.0f64; 3]; 3];
        for k in 0..dim {
            grid_rows[k] = basis[k];
        }
        for k in dim..3 {
            grid_rows[k] = q[k];
        }
        let grid_cell = [
            grid_rows[0][0],
            grid_rows[0][1],
            grid_rows[0][2],
            grid_rows[1][0],
            grid_rows[1][1],
            grid_rows[1][2],
            grid_rows[2][0],
            grid_rows[2][1],
            grid_rows[2][2],
        ];
        let grid_inv = invert_cell_row_major(&grid_cell)?;
        let grid_inv_col_norm = [
            (grid_inv[0] * grid_inv[0] + grid_inv[3] * grid_inv[3] + grid_inv[6] * grid_inv[6])
                .sqrt(),
            (grid_inv[1] * grid_inv[1] + grid_inv[4] * grid_inv[4] + grid_inv[7] * grid_inv[7])
                .sqrt(),
            (grid_inv[2] * grid_inv[2] + grid_inv[5] * grid_inv[5] + grid_inv[8] * grid_inv[8])
                .sqrt(),
        ];
        if !grid_inv_col_norm.iter().all(|v| v.is_finite() && *v > 0.0) {
            return None;
        }

        let mut is_basis_ortho = true;
        let mut min_diag = f64::INFINITY;
        for k in 0..dim {
            if r[k][k] < min_diag {
                min_diag = r[k][k];
            }
            for j in 0..k {
                if r[j][k] != 0.0 {
                    is_basis_ortho = false;
                }
            }
        }
        let babai_exact_sq_limit = if min_diag < 1e150 {
            0.25 * min_diag * min_diag * (1.0 - 1e-12)
        } else {
            0.0
        };

        Some(Self {
            dim,
            basis,
            q,
            r,
            babai_exact_sq_limit,
            is_basis_ortho,
            grid_inv,
            grid_inv_col_norm,
            grid_pbc: [true, dim >= 2, dim >= 3],
        })
    }

    #[inline]
    fn to_grid_fractional(&self, r: [f64; 3]) -> [f64; 3] {
        multiply_row_mat(r, &self.grid_inv)
    }

    #[inline]
    fn fp_axis_bounds(center: f64, rad: f64, diag: f64) -> Option<(i64, i64)> {
        const MAX_FP_AXIS_SPAN: f64 = 1024.0;
        const MAX_FP_ABS_INDEX: f64 = 1_000_000.0;
        if !center.is_finite() || !rad.is_finite() || !diag.is_finite() || diag <= 0.0 {
            return None;
        }
        let lo = ((center - rad) / diag).ceil();
        let hi = ((center + rad) / diag).floor();
        if !lo.is_finite()
            || !hi.is_finite()
            || lo.abs() > MAX_FP_ABS_INDEX
            || hi.abs() > MAX_FP_ABS_INDEX
            || (hi - lo) > MAX_FP_AXIS_SPAN
        {
            return None;
        }
        Some((lo as i64, hi as i64))
    }

    #[inline]
    fn delta(&self, a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
        let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        if !(d[0].is_finite() && d[1].is_finite() && d[2].is_finite()) {
            return d;
        }
        if self.is_basis_ortho {
            let mut out = d;
            for k in 0..self.dim {
                let n = (dot3(self.q[k], d) / self.r[k][k]).round();
                if n.is_finite() && n != 0.0 {
                    out[0] -= n * self.basis[k][0];
                    out[1] -= n * self.basis[k][1];
                    out[2] -= n * self.basis[k][2];
                }
            }
            return out;
        }

        if self.dim == 2 {
            let y0 = dot3(self.q[0], d);
            let y1 = dot3(self.q[1], d);
            let bn1 = (y1 / self.r[1][1]).round();
            let bn0 = ((y0 - self.r[0][1] * bn1) / self.r[0][0]).round();
            if !(bn0.is_finite() && bn1.is_finite()) {
                return d;
            }
            let d0 = [
                d[0] - bn0 * self.basis[0][0] - bn1 * self.basis[1][0],
                d[1] - bn0 * self.basis[0][1] - bn1 * self.basis[1][1],
                d[2] - bn0 * self.basis[0][2] - bn1 * self.basis[1][2],
            ];
            if !(d0[0].is_finite() && d0[1].is_finite() && d0[2].is_finite()) {
                return d;
            }
            let yr0 = dot3(self.q[0], d0);
            let yr1 = dot3(self.q[1], d0);
            let mut best_sq = yr0 * yr0 + yr1 * yr1;
            if !best_sq.is_finite() || best_sq <= self.babai_exact_sq_limit {
                return d0;
            }
            let mut best_dn0 = 0.0f64;
            let mut best_dn1 = 0.0f64;
            let rad1 = best_sq.sqrt() * (1.0 + 1e-12) + 1e-12;
            let Some((n1_min, n1_max)) = Self::fp_axis_bounds(yr1, rad1, self.r[1][1]) else {
                return d0;
            };
            for i1 in n1_min..=n1_max {
                let fn1 = i1 as f64;
                let e1 = yr1 - self.r[1][1] * fn1;
                let e1_sq = e1 * e1;
                if e1_sq >= best_sq {
                    continue;
                }
                let y0_adj = yr0 - self.r[0][1] * fn1;
                let fn0 = (y0_adj / self.r[0][0]).round();
                let e0 = y0_adj - self.r[0][0] * fn0;
                let cand_sq = e1_sq + e0 * e0;
                if cand_sq < best_sq {
                    best_sq = cand_sq;
                    best_dn0 = fn0;
                    best_dn1 = fn1;
                }
            }
            return [
                d0[0] - best_dn0 * self.basis[0][0] - best_dn1 * self.basis[1][0],
                d0[1] - best_dn0 * self.basis[0][1] - best_dn1 * self.basis[1][1],
                d0[2] - best_dn0 * self.basis[0][2] - best_dn1 * self.basis[1][2],
            ];
        }

        // dim == 3 non-orthogonal: Babai nearest-plane + exact Fincke-Pohst sphere decoding.
        let y0 = dot3(self.q[0], d);
        let y1 = dot3(self.q[1], d);
        let y2 = dot3(self.q[2], d);
        let bn2 = (y2 / self.r[2][2]).round();
        let bn1 = ((y1 - self.r[1][2] * bn2) / self.r[1][1]).round();
        let bn0 = ((y0 - self.r[0][2] * bn2 - self.r[0][1] * bn1) / self.r[0][0]).round();
        if !(bn0.is_finite() && bn1.is_finite() && bn2.is_finite()) {
            return d;
        }
        let d0 = [
            d[0] - bn0 * self.basis[0][0] - bn1 * self.basis[1][0] - bn2 * self.basis[2][0],
            d[1] - bn0 * self.basis[0][1] - bn1 * self.basis[1][1] - bn2 * self.basis[2][1],
            d[2] - bn0 * self.basis[0][2] - bn1 * self.basis[1][2] - bn2 * self.basis[2][2],
        ];
        if !(d0[0].is_finite() && d0[1].is_finite() && d0[2].is_finite()) {
            return d;
        }
        let yr0 = dot3(self.q[0], d0);
        let yr1 = dot3(self.q[1], d0);
        let yr2 = dot3(self.q[2], d0);
        let mut best_sq = yr0 * yr0 + yr1 * yr1 + yr2 * yr2;
        if !best_sq.is_finite() || best_sq <= self.babai_exact_sq_limit {
            return d0;
        }
        let mut best_dn0 = 0.0f64;
        let mut best_dn1 = 0.0f64;
        let mut best_dn2 = 0.0f64;
        let rad2 = best_sq.sqrt() * (1.0 + 1e-12) + 1e-12;
        let Some((n2_min, n2_max)) = Self::fp_axis_bounds(yr2, rad2, self.r[2][2]) else {
            return d0;
        };
        const MAX_FP_STEPS: usize = 4096;
        let mut steps = 0usize;
        'outer: for i2 in n2_min..=n2_max {
            let fn2 = i2 as f64;
            let e2 = yr2 - self.r[2][2] * fn2;
            let e2_sq = e2 * e2;
            if e2_sq >= best_sq {
                continue;
            }
            let rad1 = (best_sq - e2_sq).sqrt() * (1.0 + 1e-12) + 1e-12;
            let y1_adj = yr1 - self.r[1][2] * fn2;
            let Some((n1_min, n1_max)) = Self::fp_axis_bounds(y1_adj, rad1, self.r[1][1]) else {
                break 'outer;
            };
            for i1 in n1_min..=n1_max {
                steps += 1;
                if steps > MAX_FP_STEPS {
                    break 'outer;
                }
                let fn1 = i1 as f64;
                let e1 = y1_adj - self.r[1][1] * fn1;
                let e12_sq = e2_sq + e1 * e1;
                if e12_sq >= best_sq {
                    continue;
                }
                let y0_adj = yr0 - self.r[0][2] * fn2 - self.r[0][1] * fn1;
                let fn0 = (y0_adj / self.r[0][0]).round();
                let e0 = y0_adj - self.r[0][0] * fn0;
                let cand_sq = e12_sq + e0 * e0;
                if cand_sq < best_sq {
                    best_sq = cand_sq;
                    best_dn0 = fn0;
                    best_dn1 = fn1;
                    best_dn2 = fn2;
                }
            }
        }
        [
            d0[0]
                - best_dn0 * self.basis[0][0]
                - best_dn1 * self.basis[1][0]
                - best_dn2 * self.basis[2][0],
            d0[1]
                - best_dn0 * self.basis[0][1]
                - best_dn1 * self.basis[1][1]
                - best_dn2 * self.basis[2][1],
            d0[2]
                - best_dn0 * self.basis[0][2]
                - best_dn1 * self.basis[1][2]
                - best_dn2 * self.basis[2][2],
        ]
    }
}

#[inline]
fn pair_delta(pbc: Option<&PbcCell>, a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    match pbc {
        Some(cell) => cell.delta(a, b),
        None => [b[0] - a[0], b[1] - a[1], b[2] - a[2]],
    }
}

#[inline]
fn frame_pos(frame: &Frame, idx: usize) -> [f64; 3] {
    let off = idx * 3;
    [
        frame.positions[off],
        frame.positions[off + 1],
        frame.positions[off + 2],
    ]
}

#[inline]
fn cell_hash(ix: i32, iy: i32, iz: i32, mask: usize) -> usize {
    let h = ix
        .wrapping_mul(73_856_093)
        ^ iy.wrapping_mul(19_349_663)
        ^ iz.wrapping_mul(83_492_791);
    (h as usize) & mask
}

enum GridKind {
    Cartesian {
        inv_h: f64,
    },
    Periodic {
        pbc: PbcCell,
        /// > 0 for periodic axis (number of wrapped bins); 0 for non-periodic axis (unwrapped).
        n_bins: [i32; 3],
        /// Inverse fractional bin width for non-periodic axes.
        inv_bin_w: [f64; 3],
        offsets: [[i32; 3]; 3],
        offset_lens: [usize; 3],
    },
}

struct SpatialGrid {
    kind: GridKind,
    mask: usize,
    head: Vec<i32>,
    next: Vec<i32>,
    cell_x: Vec<i32>,
    cell_y: Vec<i32>,
    cell_z: Vec<i32>,
    item_ids: Vec<usize>,
}

impl SpatialGrid {
    fn build(
        frame: &Frame,
        indices: &[usize],
        cutoff: f64,
        pbc: Option<PbcCell>,
    ) -> Option<Self> {
        if indices.is_empty() || !cutoff.is_finite() || cutoff <= 1e-9 {
            return None;
        }
        let kind = match pbc {
            None => GridKind::Cartesian {
                inv_h: 1.0 / cutoff.max(1.0),
            },
            Some(pbc_cell) => {
                let mut n_bins = [0i32; 3];
                let mut inv_bin_w = [0.0f64; 3];
                let mut offsets = [[-1i32, 0, 1]; 3];
                let mut offset_lens = [3usize; 3];
                let mut all_single_periodic = true;
                for k in 0..3 {
                    let w_frac = (cutoff * pbc_cell.grid_inv_col_norm[k]) * 1.0001 + 1e-9;
                    if !w_frac.is_finite() || w_frac <= 0.0 {
                        return None;
                    }
                    if pbc_cell.grid_pbc[k] {
                        let nb = if w_frac >= 0.5 {
                            1
                        } else {
                            ((1.0 / w_frac).floor() as i32).clamp(1, 128)
                        };
                        n_bins[k] = nb;
                        if nb > 1 {
                            all_single_periodic = false;
                        }
                        if nb == 1 {
                            offsets[k] = [0, 0, 0];
                            offset_lens[k] = 1;
                        } else if nb == 2 {
                            offsets[k] = [0, 1, 0];
                            offset_lens[k] = 2;
                        } else {
                            offsets[k] = [-1, 0, 1];
                            offset_lens[k] = 3;
                        }
                    } else {
                        all_single_periodic = false;
                        n_bins[k] = 0;
                        inv_bin_w[k] = 1.0 / w_frac.max(1e-6);
                        offsets[k] = [-1, 0, 1];
                        offset_lens[k] = 3;
                    }
                }
                if all_single_periodic {
                    return None;
                }
                GridKind::Periodic {
                    pbc: pbc_cell,
                    n_bins,
                    inv_bin_w,
                    offsets,
                    offset_lens,
                }
            }
        };

        let count = indices.len();
        let table_size = (count.saturating_mul(2)).next_power_of_two().max(64);
        let mask = table_size - 1;
        let mut grid = Self {
            kind,
            mask,
            head: vec![-1; table_size],
            next: vec![-1; count],
            cell_x: vec![0; count],
            cell_y: vec![0; count],
            cell_z: vec![0; count],
            item_ids: indices.to_vec(),
        };

        for (slot_idx, &atom_idx) in indices.iter().enumerate() {
            let [cx, cy, cz] = grid.cell_coords(frame_pos(frame, atom_idx))?;
            grid.cell_x[slot_idx] = cx;
            grid.cell_y[slot_idx] = cy;
            grid.cell_z[slot_idx] = cz;
            let bucket = cell_hash(cx, cy, cz, mask);
            grid.next[slot_idx] = grid.head[bucket];
            grid.head[bucket] = slot_idx as i32;
        }
        Some(grid)
    }

    #[inline]
    fn cell_coords(&self, pos: [f64; 3]) -> Option<[i32; 3]> {
        if !(pos[0].is_finite() && pos[1].is_finite() && pos[2].is_finite()) {
            return None;
        }
        match &self.kind {
            GridKind::Cartesian { inv_h } => {
                let fx = (pos[0] * inv_h).floor();
                let fy = (pos[1] * inv_h).floor();
                let fz = (pos[2] * inv_h).floor();
                if fx.abs() > 1e8 || fy.abs() > 1e8 || fz.abs() > 1e8 {
                    return None;
                }
                Some([fx as i32, fy as i32, fz as i32])
            }
            GridKind::Periodic {
                pbc,
                n_bins,
                inv_bin_w,
                ..
            } => {
                let frac = pbc.to_grid_fractional(pos);
                let mut out = [0i32; 3];
                for k in 0..3 {
                    if !frac[k].is_finite() {
                        return None;
                    }
                    let nb = n_bins[k];
                    if nb > 0 {
                        let mut w = frac[k] - frac[k].floor();
                        if w < 0.0 || w >= 1.0 {
                            w = 0.0;
                        }
                        let mut bin = (w * nb as f64) as i32;
                        if bin >= nb {
                            bin = nb - 1;
                        }
                        out[k] = bin;
                    } else {
                        let scaled = (frac[k] * inv_bin_w[k]).floor();
                        if scaled.abs() > 1e8 {
                            return None;
                        }
                        out[k] = scaled as i32;
                    }
                }
                Some(out)
            }
        }
    }

    #[inline]
    fn for_each_neighbor(
        &self,
        pos: [f64; 3],
        mut visit: impl FnMut(usize) -> bool,
    ) -> bool {
        let Some([ix, iy, iz]) = self.cell_coords(pos) else {
            return false;
        };
        let (n_bins, offsets, offset_lens) = match &self.kind {
            GridKind::Cartesian { .. } => ([0i32; 3], [[-1i32, 0, 1]; 3], [3usize; 3]),
            GridKind::Periodic {
                n_bins,
                offsets,
                offset_lens,
                ..
            } => (*n_bins, *offsets, *offset_lens),
        };

        for ox in 0..offset_lens[0] {
            let nx = if n_bins[0] > 0 {
                (ix + offsets[0][ox]).rem_euclid(n_bins[0])
            } else {
                ix + offsets[0][ox]
            };
            for oy in 0..offset_lens[1] {
                let ny = if n_bins[1] > 0 {
                    (iy + offsets[1][oy]).rem_euclid(n_bins[1])
                } else {
                    iy + offsets[1][oy]
                };
                for oz in 0..offset_lens[2] {
                    let nz = if n_bins[2] > 0 {
                        (iz + offsets[2][oz]).rem_euclid(n_bins[2])
                    } else {
                        iz + offsets[2][oz]
                    };
                    let mut entry = self.head[cell_hash(nx, ny, nz, self.mask)];
                    while entry >= 0 {
                        let slot = entry as usize;
                        if self.cell_x[slot] == nx
                            && self.cell_y[slot] == ny
                            && self.cell_z[slot] == nz
                        {
                            if !visit(self.item_ids[slot]) {
                                return true;
                            }
                        }
                        entry = self.next[slot];
                    }
                }
            }
        }
        true
    }
}

fn build_adjacency_direct(
    frame: &Frame,
    radii: &[f64],
    scale: f64,
    pbc: Option<&PbcCell>,
) -> Vec<Vec<usize>> {
    let n = frame.n_atoms();
    let mut adj = vec![Vec::new(); n];
    for i in 0..n {
        let pi = frame_pos(frame, i);
        let ri = radii[i];
        for j in (i + 1)..n {
            let pj = frame_pos(frame, j);
            let cutoff = (ri + radii[j]) * scale;
            let d = pair_delta(pbc, pi, pj);
            let dist2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
            if dist2 > 1e-6 && dist2 <= cutoff * cutoff {
                adj[i].push(j);
                adj[j].push(i);
            }
        }
    }
    adj
}

fn build_adjacency(frame: &Frame, bond_scale: f64, use_pbc: bool) -> Vec<Vec<usize>> {
    let n = frame.n_atoms();
    if n <= 1 {
        return vec![Vec::new(); n];
    }
    let scale = bond_scale.clamp(0.4, 3.0);
    let radii: Vec<f64> = frame
        .numbers
        .iter()
        .map(|&z| covalent_radius(z.clamp(0, u8::MAX as i32) as u8))
        .collect();
    let pbc = PbcCell::from_frame(frame, use_pbc);

    if n <= 64 {
        return build_adjacency_direct(frame, &radii, scale, pbc.as_ref());
    }

    let max_radius = radii.iter().copied().fold(0.0f64, f64::max);
    let max_cut = (2.0 * max_radius * scale).max(0.5);
    let all_indices: Vec<usize> = (0..n).collect();
    let Some(grid) = SpatialGrid::build(frame, &all_indices, max_cut, pbc) else {
        return build_adjacency_direct(frame, &radii, scale, pbc.as_ref());
    };

    let mut adj = vec![Vec::new(); n];
    for i in 0..n {
        let pi = frame_pos(frame, i);
        let ri = radii[i];
        let ok = grid.for_each_neighbor(pi, |j| {
            if j > i {
                let pj = frame_pos(frame, j);
                let cutoff = (ri + radii[j]) * scale;
                let d = pair_delta(pbc.as_ref(), pi, pj);
                let dist2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
                if dist2 > 1e-6 && dist2 <= cutoff * cutoff {
                    adj[i].push(j);
                    adj[j].push(i);
                }
            }
            true
        });
        if !ok {
            return build_adjacency_direct(frame, &radii, scale, pbc.as_ref());
        }
    }
    for neighbors in &mut adj {
        neighbors.sort_unstable();
    }
    adj
}

fn atoms_within_radius(
    frame: &Frame,
    pbc: Option<&PbcCell>,
    anchors: &[usize],
    radius: f64,
) -> Vec<bool> {
    let n = frame.n_atoms();
    let mut inside = vec![false; n];
    if anchors.is_empty() || n == 0 {
        return inside;
    }
    let r2 = radius * radius;
    let use_grid = anchors.len().saturating_mul(n) > 4096;
    if use_grid
        && let Some(grid) = SpatialGrid::build(frame, anchors, radius, pbc.copied())
    {
        for i in 0..n {
            let pi = frame_pos(frame, i);
            let mut hit = false;
            let ok = grid.for_each_neighbor(pi, |a| {
                let pa = frame_pos(frame, a);
                let d = pair_delta(pbc, pa, pi);
                if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] <= r2 {
                    hit = true;
                    return false;
                }
                true
            });
            if !ok {
                for &a in anchors {
                    let pa = frame_pos(frame, a);
                    let d = pair_delta(pbc, pa, pi);
                    if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] <= r2 {
                        hit = true;
                        break;
                    }
                }
            }
            inside[i] = hit;
        }
        return inside;
    }

    for i in 0..n {
        let pi = frame_pos(frame, i);
        for &a in anchors {
            let pa = frame_pos(frame, a);
            let d = pair_delta(pbc, pa, pi);
            if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] <= r2 {
                inside[i] = true;
                break;
            }
        }
    }
    inside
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

fn validate_dynamic_display_params(
    bond_scale: f64,
    default_style: &str,
    rules: &[DynamicDisplayRule],
) -> AppResult<()> {
    if !(bond_scale.is_finite() && (0.4..=3.0).contains(&bond_scale)) {
        return Err(AppError::bad_request(
            "INVALID_BOND_SCALE",
            "bond_scale must be between 0.4 and 3.0",
        ));
    }
    if !matches!(
        default_style,
        "stick" | "sphere" | "line" | "dim" | "hidden"
    ) {
        return Err(AppError::bad_request(
            "INVALID_DYNAMIC_DISPLAY_RULE",
            format!("Unsupported default_style: {default_style}"),
        ));
    }
    for rule in rules {
        if !matches!(
            rule.rule_type.as_str(),
            "atoms" | "formula" | "shell" | "coordination" | "slice" | "minority" | "element_fixed"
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
    let (_, reader, _, reader_key) = open_reader_with_key(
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
    let graph = get_or_build_fragment_graph(
        reader_key.as_ref(),
        req.frame_index,
        &frame,
        req.bond_scale,
        req.use_pbc,
    );
    let pbc = PbcCell::from_frame(&frame, req.use_pbc);

    let seeds: Vec<usize> = req.seed_atoms.iter().copied().filter(|&i| i < n).collect();
    let mut selected = vec![false; n];
    let mut wrapped_positions: Option<Vec<[f64; 3]>> = None;

    match req.mode.as_str() {
        "whole_molecule_wrap" => {
            let mut pos: Vec<[f64; 3]> = (0..n).map(|i| frame_pos(&frame, i)).collect();
            let mut visited = vec![false; n];
            let mut q = VecDeque::new();
            for members in &graph.comps {
                if members.len() <= 1 {
                    continue;
                }
                let start = members[0];
                visited[start] = true;
                q.push_back(start);
                while let Some(u) = q.pop_front() {
                    let pu = pos[u];
                    for &v in &graph.adj[u] {
                        if !visited[v] {
                            visited[v] = true;
                            let d = pair_delta(pbc.as_ref(), pu, pos[v]);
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
                .map(|&s| graph.comp_formulas[graph.comp_id[s]].as_str())
                .collect();
            for (cid, members) in graph.comps.iter().enumerate() {
                if target_formulas.contains(graph.comp_formulas[cid].as_str()) {
                    for &m in members {
                        selected[m] = true;
                    }
                }
            }
        }
        "within_radius" => {
            let r = req.radius.unwrap_or(3.5).clamp(0.01, 50.0);
            let hit = atoms_within_radius(&frame, pbc.as_ref(), &seeds, r);
            if req.expand_fragments {
                let mut hit_cids = vec![false; graph.comps.len()];
                for (idx, &is_hit) in hit.iter().enumerate() {
                    if is_hit {
                        hit_cids[graph.comp_id[idx]] = true;
                    }
                }
                for (cid, &is_hit) in hit_cids.iter().enumerate() {
                    if is_hit {
                        for &m in &graph.comps[cid] {
                            selected[m] = true;
                        }
                    }
                }
            } else {
                selected = hit;
            }
        }
        _ => {
            // connected
            for &s in &seeds {
                for &m in &graph.comps[graph.comp_id[s]] {
                    selected[m] = true;
                }
            }
        }
    }

    let atom_indices: Vec<usize> = selected
        .iter()
        .enumerate()
        .filter_map(|(i, &flag)| flag.then_some(i))
        .collect();
    let mut matched_cids = HashSet::new();
    for &idx in &atom_indices {
        matched_cids.insert(graph.comp_id[idx]);
    }
    let mut formulas: Vec<String> = matched_cids
        .iter()
        .map(|&cid| graph.comp_formulas[cid].clone())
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

fn rules_need_fragment_graph(rules: &[DynamicDisplayRule]) -> bool {
    rules.iter().any(|rule| {
        if !rule.enabled {
            return false;
        }
        match rule.rule_type.as_str() {
            "formula" | "coordination" | "minority" => true,
            "shell" | "slice" => rule.expand_fragments,
            _ => false,
        }
    })
}

fn expand_mask_to_fragments(mask: &mut [bool], graph: &FragmentGraph) {
    let mut hit_cids = vec![false; graph.comps.len()];
    for (idx, &flag) in mask.iter().enumerate() {
        if flag {
            hit_cids[graph.comp_id[idx]] = true;
        }
    }
    for (cid, &is_hit) in hit_cids.iter().enumerate() {
        if is_hit {
            for &m in &graph.comps[cid] {
                mask[m] = true;
            }
        }
    }
}

fn evaluate_dynamic_display_frame(
    reader_key: Option<&ReaderCacheKey>,
    frame_index: usize,
    frame: &Frame,
    bond_scale: f64,
    use_pbc: bool,
    default_style: &str,
    rules: &[DynamicDisplayRule],
    needs_graph: bool,
) -> AseDynamicDisplayResponse {
    let n = frame.n_atoms();
    let graph: Option<Arc<FragmentGraph>> = if needs_graph {
        Some(get_or_build_fragment_graph(
            reader_key,
            frame_index,
            frame,
            bond_scale,
            use_pbc,
        ))
    } else {
        peek_cached_fragment_graph(reader_key, frame_index, bond_scale, use_pbc)
    };
    let available_formulas = graph
        .as_ref()
        .map(|g| g.available_formulas.clone())
        .unwrap_or_default();

    let needs_pbc = rules
        .iter()
        .any(|r| r.enabled && r.rule_type == "shell");
    let pbc = if needs_pbc {
        PbcCell::from_frame(frame, use_pbc)
    } else {
        None
    };

    let needs_cell_inv = rules
        .iter()
        .any(|r| r.enabled && r.rule_type == "slice" && r.fractional);
    let cell_inv = if needs_cell_inv {
        frame
            .cell
            .filter(|c| is_nonzero_cell(c))
            .and_then(|c| invert_cell_row_major(&c))
    } else {
        None
    };

    let needs_fixed = rules
        .iter()
        .any(|r| r.enabled && r.rule_type == "element_fixed" && r.fixed_only);
    let mut fixed_mask = Vec::new();
    if needs_fixed {
        fixed_mask.resize(n, false);
        for idx in frame.fixed_indices() {
            if idx < n {
                fixed_mask[idx] = true;
            }
        }
    }

    let mut atom_modes = vec![style_code(default_style); n];
    let mut rule_match_counts = BTreeMap::new();
    let mut matched = vec![false; n];

    for rule in rules {
        if !rule.enabled {
            continue;
        }
        let code = style_code(&rule.style);
        matched.fill(false);
        match rule.rule_type.as_str() {
            "atoms" => {
                if rule.outside {
                    matched.fill(true);
                    for &i in &rule.atom_indices {
                        if i < n {
                            matched[i] = false;
                        }
                    }
                } else {
                    for &i in &rule.atom_indices {
                        if i < n {
                            matched[i] = true;
                        }
                    }
                }
            }
            "formula" => {
                if let Some(ref g) = graph {
                    let want: HashSet<&str> = rule.formulas.iter().map(String::as_str).collect();
                    for (cid, members) in g.comps.iter().enumerate() {
                        if want.contains(g.comp_formulas[cid].as_str()) {
                            for &m in members {
                                matched[m] = true;
                            }
                        }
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
                let mut inside = atoms_within_radius(frame, pbc.as_ref(), &anchors, rule.radius);
                if rule.expand_fragments
                    && let Some(ref g) = graph
                {
                    expand_mask_to_fragments(&mut inside, g);
                }
                if rule.outside {
                    for i in 0..n {
                        matched[i] = !inside[i];
                    }
                } else {
                    matched.copy_from_slice(&inside);
                }
            }
            "coordination" => {
                if let Some(ref g) = graph {
                    let syms: HashSet<&str> = rule.elements.iter().map(String::as_str).collect();
                    for i in 0..n {
                        if !syms.is_empty() && !syms.contains(symbol_for_number(frame.numbers[i])) {
                            continue;
                        }
                        let deg = g.adj[i].len();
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
                            matched[i] = true;
                        }
                    }
                    if rule.expand_fragments {
                        expand_mask_to_fragments(&mut matched, g);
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
                    let p = frame_pos(frame, i);
                    let val = if rule.fractional {
                        if let Some(ref inv) = cell_inv {
                            multiply_row_mat(p, inv)[axis]
                        } else {
                            p[axis]
                        }
                    } else {
                        p[axis]
                    };
                    let ok_min = rule.min_val.map(|m| val >= m).unwrap_or(true);
                    let ok_max = rule.max_val.map(|m| val <= m).unwrap_or(true);
                    if ok_min && ok_max {
                        matched[i] = true;
                    }
                }
                if rule.expand_fragments
                    && let Some(ref g) = graph
                {
                    expand_mask_to_fragments(&mut matched, g);
                }
                if rule.outside {
                    for flag in &mut matched {
                        *flag = !*flag;
                    }
                }
            }
            "minority" => {
                if let Some(ref g) = graph {
                    let total_comps = g.comps.len().max(1) as f64;
                    for (cid, members) in g.comps.iter().enumerate() {
                        let frac = g
                            .formula_counts
                            .get(&g.comp_formulas[cid])
                            .copied()
                            .unwrap_or(0) as f64
                            / total_comps;
                        let is_minor = frac <= rule.max_fraction;
                        if is_minor != rule.invert {
                            for &m in members {
                                matched[m] = true;
                            }
                        }
                    }
                }
            }
            "element_fixed" => {
                let syms: HashSet<&str> = rule.elements.iter().map(String::as_str).collect();
                for i in 0..n {
                    let sym_ok =
                        syms.is_empty() || syms.contains(symbol_for_number(frame.numbers[i]));
                    let fix_ok = !rule.fixed_only || fixed_mask[i];
                    if sym_ok && fix_ok {
                        matched[i] = true;
                    }
                }
            }
            _ => {}
        }
        let mut count = 0usize;
        for i in 0..n {
            if matched[i] {
                atom_modes[i] = code;
                count += 1;
            }
        }
        rule_match_counts.insert(rule.id.clone(), count);
    }

    AseDynamicDisplayResponse {
        frame_index,
        atom_modes,
        rule_match_counts,
        available_formulas,
    }
}

pub fn evaluate_dynamic_display(
    security: &WorkspaceSecurity,
    settings: &Settings,
    req: &AseDynamicDisplayRequest,
    cancel: Option<&CancelToken>,
) -> AppResult<AseDynamicDisplayResponse> {
    validate_dynamic_display_params(req.bond_scale, &req.default_style, &req.rules)?;
    let (_, reader, _, reader_key) = open_reader_with_key(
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
    check_atoms_limit(frame.n_atoms(), settings)?;
    let needs_graph = rules_need_fragment_graph(&req.rules);
    Ok(evaluate_dynamic_display_frame(
        reader_key.as_ref(),
        req.frame_index,
        &frame,
        req.bond_scale,
        req.use_pbc,
        &req.default_style,
        &req.rules,
        needs_graph,
    ))
}

pub fn evaluate_dynamic_display_batch(
    security: &WorkspaceSecurity,
    settings: &Settings,
    req: &AseDynamicDisplayBatchRequest,
    cancel: Option<&CancelToken>,
) -> AppResult<AseDynamicDisplayBatchResponse> {
    const MAX_DYNAMIC_DISPLAY_BATCH_INPUT: usize = 256;
    if req.frame_indices.is_empty() || req.frame_indices.len() > MAX_DYNAMIC_DISPLAY_BATCH_INPUT {
        return Err(AppError::bad_request(
            "INVALID_BATCH_FRAME_INDICES",
            format!(
                "frame_indices must contain between 1 and {MAX_DYNAMIC_DISPLAY_BATCH_INPUT} items (at most {MAX_DYNAMIC_DISPLAY_BATCH_FRAMES} unique)"
            ),
        ));
    }
    let mut seen_indices = HashSet::with_capacity(req.frame_indices.len());
    let mut unique_indices =
        Vec::with_capacity(req.frame_indices.len().min(MAX_DYNAMIC_DISPLAY_BATCH_FRAMES));
    for &idx in &req.frame_indices {
        if seen_indices.insert(idx) {
            unique_indices.push(idx);
        }
    }
    if unique_indices.len() > MAX_DYNAMIC_DISPLAY_BATCH_FRAMES {
        return Err(AppError::bad_request(
            "INVALID_BATCH_FRAME_INDICES",
            format!(
                "frame_indices must contain at most {MAX_DYNAMIC_DISPLAY_BATCH_FRAMES} unique items"
            ),
        ));
    }
    validate_dynamic_display_params(req.bond_scale, &req.default_style, &req.rules)?;
    let (_, reader, _, reader_key) = open_reader_with_key(
        security,
        settings,
        &req.path,
        req.format.as_deref(),
        req.force,
        cancel,
    )?;
    let total_frames = reader.len();
    for &idx in &unique_indices {
        if idx >= total_frames {
            return Err(frame_out_of_range_error(idx, total_frames));
        }
    }

    let needs_graph = rules_need_fragment_graph(&req.rules);
    let mut frames = Vec::with_capacity(unique_indices.len());
    for &idx in &unique_indices {
        if let Some(tok) = cancel
            && tok.is_cancelled()
        {
            return Err(request_cancelled_error());
        }
        let frame = reader.read_frame(idx)?;
        check_atoms_limit(frame.n_atoms(), settings)?;
        frames.push(evaluate_dynamic_display_frame(
            reader_key.as_ref(),
            idx,
            &frame,
            req.bond_scale,
            req.use_pbc,
            &req.default_style,
            &req.rules,
            needs_graph,
        ));
    }
    Ok(AseDynamicDisplayBatchResponse { frames })
}

#[cfg(test)]
mod tests {
    use super::{
        build_metric_series, checked_frame_indices, stream_warmup_chunk_count, StreamFrameCursor,
        STREAM_WARMUP_TARGET_BYTES,
    };

    #[test]
    fn metrics_preserve_spikes_and_single_finite_observation_under_point_cap() {
        let mut values = vec![Some(1.0); 137];
        values[25] = Some(-10.0);
        values[101] = Some(30.0);
        let result = build_metric_series(&values, 16).unwrap();
        assert!(result.indices.len() <= 16);
        for index in [0, 25, 101, 136] {
            assert!(result.indices.contains(&index));
        }
        assert_eq!(result.min_frame, Some(25));
        assert_eq!(result.max_frame, Some(101));

        let mut sparse = vec![None; 137];
        sparse[79] = Some(24.0);
        let result = build_metric_series(&sparse, 16).unwrap();
        assert_eq!(result.indices, vec![79]);
        assert_eq!(result.values, vec![24.0]);
    }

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

    #[test]
    fn pbc_cell_exact_mic_handles_skew_and_singular_slab_and_grid_matches_direct() {
        use super::{
            atoms_within_radius, build_adjacency, build_adjacency_direct, covalent_radius,
            frame_pos, norm_sq3, pair_delta, PbcCell,
        };
        use strucio_core::Frame;

        // Exact brute-force periodic nearest-image enumerator on raw lattice vectors.
        fn brute_force_min_dist_sq(
            cell: [f64; 9],
            pbc: [bool; 3],
            a: [f64; 3],
            b: [f64; 3],
            search_radius: i32,
        ) -> f64 {
            let v0 = [cell[0], cell[1], cell[2]];
            let v1 = [cell[3], cell[4], cell[5]];
            let v2 = [cell[6], cell[7], cell[8]];
            let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let r0 = if pbc[0] { -search_radius..=search_radius } else { 0..=0 };
            let r1 = if pbc[1] { -search_radius..=search_radius } else { 0..=0 };
            let r2 = if pbc[2] { -search_radius..=search_radius } else { 0..=0 };
            let mut best = f64::INFINITY;
            for n0 in r0 {
                for n1 in r1.clone() {
                    for n2 in r2.clone() {
                        let cand = [
                            d[0] - n0 as f64 * v0[0] - n1 as f64 * v1[0] - n2 as f64 * v2[0],
                            d[1] - n0 as f64 * v0[1] - n1 as f64 * v1[1] - n2 as f64 * v2[1],
                            d[2] - n0 as f64 * v0[2] - n1 as f64 * v1[2] - n2 as f64 * v2[2],
                        ];
                        let ns = norm_sq3(cand);
                        if ns < best {
                            best = ns;
                        }
                    }
                }
            }
            best
        }

        // 1) Acute-skew counterexample + singular zero third vector (rank-2 2D slab):
        //    a = (1, 0, 0), b = (0.9, 0.1, 0), c = (0, 0, 0), pbc = [true, true, false].
        let acute_slab = [1.0, 0.0, 0.0, 0.9, 0.1, 0.0, 0.0, 0.0, 0.0];
        let slab_frame = Frame {
            numbers: vec![8, 1],
            positions: vec![0.0, 0.0, 0.0, 0.931, 0.049, 0.0],
            cell: Some(acute_slab),
            pbc: [true, true, false],
            ..Frame::default()
        };
        let slab_pbc = PbcCell::from_frame(&slab_frame, true).expect("rank-2 slab must build PbcCell");
        let d_mic = slab_pbc.delta([0.0, 0.0, 0.0], [0.931, 0.049, 0.0]);
        let expected_sq = brute_force_min_dist_sq(
            acute_slab,
            [true, true, false],
            [0.0, 0.0, 0.0],
            [0.931, 0.049, 0.0],
            8,
        );
        assert!(
            (norm_sq3(d_mic) - expected_sq).abs() < 1e-11,
            "acute skew MIC failed: got {:?} (sq={}), expected sq={}",
            d_mic,
            norm_sq3(d_mic),
            expected_sq
        );
        assert!((d_mic[0] - 0.031).abs() < 1e-11 && (d_mic[1] + 0.051).abs() < 1e-11);

        // 2) Rank-2 slab with zero Z vector: O-H bond & shell across in-plane boundary must work!
        let slab_2d_cell = [10.0, 0.0, 0.0, 9.0, 1.0, 0.0, 0.0, 0.0, 0.0];
        let slab_bond_frame = Frame {
            numbers: vec![8, 1, 1],
            positions: vec![
                0.0, 0.0, 5.0,
                9.31, 0.49, 5.0,
                0.0, 0.0, 15.0,
            ],
            cell: Some(slab_2d_cell),
            pbc: [true, true, false],
            ..Frame::default()
        };
        let slab_adj = build_adjacency(&slab_bond_frame, 1.25, true);
        assert_eq!(slab_adj[0], vec![1]);
        assert_eq!(slab_adj[1], vec![0]);
        assert!(slab_adj[2].is_empty());
        let slab_shell_pbc = PbcCell::from_frame(&slab_bond_frame, true).unwrap();
        let slab_shell = atoms_within_radius(&slab_bond_frame, Some(&slab_shell_pbc), &[0], 2.0);
        assert_eq!(slab_shell, vec![true, true, false]);

        // 3) Rank-1 1D wire with b = c = (0, 0, 0): bond wraps along a=(6,0,0), not along y/z.
        let wire_cell = [6.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let wire_frame = Frame {
            numbers: vec![8, 1, 1],
            positions: vec![0.1, 0.0, 0.0, 5.8, 0.5, 0.0, 0.1, 5.8, 0.0],
            cell: Some(wire_cell),
            pbc: [true, false, false],
            ..Frame::default()
        };
        let wire_adj = build_adjacency(&wire_frame, 1.25, true);
        assert_eq!(wire_adj[0], vec![1]);
        assert!(wire_adj[2].is_empty());

        // 3b) Tiny shear (9e-13) must not falsely trigger orthogonal shortcut and miss nearest image.
        let tiny_shear_cell = [1.0, 0.0, 0.0, 9e-13, 1.0, 0.0, 0.0, 0.0, 0.0];
        let tiny_shear_frame = Frame {
            numbers: vec![8, 1],
            positions: vec![0.0, 0.0, 0.0, 0.49999999999996, 0.49999999999996, 0.0],
            cell: Some(tiny_shear_cell),
            pbc: [true, true, false],
            ..Frame::default()
        };
        let tiny_shear_pbc = PbcCell::from_frame(&tiny_shear_frame, true).unwrap();
        let tiny_d = tiny_shear_pbc.delta([0.0, 0.0, 0.0], [0.49999999999996, 0.49999999999996, 0.0]);
        let tiny_ref = brute_force_min_dist_sq(
            tiny_shear_cell,
            [true, true, false],
            [0.0, 0.0, 0.0],
            [0.49999999999996, 0.49999999999996, 0.0],
            2,
        );
        assert!(
            norm_sq3(tiny_d) <= tiny_ref + 1e-15,
            "tiny-shear MIC missed shorter image: got {:?} (sq={:.16}) vs ref {:.16}",
            tiny_d,
            norm_sq3(tiny_d),
            tiny_ref
        );
        assert!(tiny_d[1] < 0.0, "expected -b1 shift, got {:?}", tiny_d);

        // 3c) Huge & non-finite displacements must return promptly without overflowing or hanging.
        let skew2_frame = Frame {
            numbers: vec![8, 1],
            positions: vec![0.0, 0.0, 0.0, 1e200, 1e200, 0.0],
            cell: Some([1.0, 0.0, 0.0, 0.2, 0.9, 0.0, 0.0, 0.0, 0.0]),
            pbc: [true, true, false],
            ..Frame::default()
        };
        let skew2_pbc = PbcCell::from_frame(&skew2_frame, true).unwrap();
        let _ = skew2_pbc.delta([0.0, 0.0, 0.0], [1e200, 1e200, 0.0]);
        let _ = skew2_pbc.delta([0.0, 0.0, 0.0], [1e100, 1e100, 0.0]);
        let _ = skew2_pbc.delta([0.0, 0.0, 0.0], [f64::NAN, 1.0, 0.0]);
        let _ = skew2_pbc.delta([1e308, 0.0, 0.0], [-1e308, 0.0, 0.0]);

        let skew3_frame = Frame {
            numbers: vec![8, 1],
            positions: vec![0.0, 0.0, 0.0, 1e200, 1e200, 1e200],
            cell: Some([1.0, 0.0, 0.0, 0.2, 0.9, 0.0, 0.1, 0.2, 0.85]),
            pbc: [true, true, true],
            ..Frame::default()
        };
        let skew3_pbc = PbcCell::from_frame(&skew3_frame, true).unwrap();
        let _ = skew3_pbc.delta([0.0, 0.0, 0.0], [1e200, 1e200, 1e200]);
        let _ = skew3_pbc.delta([0.0, 0.0, 0.0], [1e100, 1e100, 1e100]);
        let _ = skew3_pbc.delta([0.0, 0.0, 0.0], [f64::INFINITY, 0.0, 0.0]);

        // 4) 240-atom sweep across strongly skewed 3D, rank-2 zero-Z slab, tilted-Z slab,
        //    high-aspect-ratio 3D slab, orthorhombic 3D, and non-PBC.
        let mut seed: u64 = 0x5eed_cafe_1234_5678;
        let mut next_f64 = || -> f64 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 11) as f64) / ((1u64 << 53) as f64)
        };
        let gen_positions = |cell: [f64; 9], next: &mut dyn FnMut() -> f64| -> (Vec<i32>, Vec<f64>) {
            let mut positions = Vec::with_capacity(80 * 3 * 3);
            let mut numbers = Vec::with_capacity(80 * 3);
            for _ in 0..80 {
                let fx = next() * 2.0 - 0.5;
                let fy = next() * 2.0 - 0.5;
                let fz = next() * 2.0 - 0.5;
                let ox = fx * cell[0] + fy * cell[3] + fz * cell[6];
                let oy = fx * cell[1] + fy * cell[4] + fz * cell[7];
                let oz = fx * cell[2] + fy * cell[5] + fz * cell[8] + fz * 6.0;
                positions.extend_from_slice(&[ox, oy, oz]);
                numbers.push(8);
                positions.extend_from_slice(&[ox + 0.76, oy + 0.58, oz]);
                numbers.push(1);
                positions.extend_from_slice(&[ox - 0.76, oy + 0.58, oz + 0.05]);
                numbers.push(1);
            }
            (numbers, positions)
        };

        let configs: [([f64; 9], Option<[f64; 9]>, [bool; 3], bool, i32); 6] = [
            // Strongly skewed 3D triclinic cell
            (
                [10.0, 0.0, 0.0, 8.5, 4.0, 0.0, 7.0, 2.5, 5.0],
                Some([10.0, 0.0, 0.0, 8.5, 4.0, 0.0, 7.0, 2.5, 5.0]),
                [true, true, true],
                true,
                6,
            ),
            // Rank-2 2D skewed slab with zero non-periodic vector
            (
                [10.0, 0.0, 0.0, 8.5, 4.0, 0.0, 0.0, 0.0, 0.0],
                Some([10.0, 0.0, 0.0, 8.5, 4.0, 0.0, 0.0, 0.0, 0.0]),
                [true, true, false],
                true,
                6,
            ),
            // 2D slab with tilted non-periodic third vector
            (
                [10.0, 0.0, 0.0, 5.0, 8.660254, 0.0, 4.0, 2.0, 24.0],
                Some([10.0, 0.0, 0.0, 5.0, 8.660254, 0.0, 4.0, 2.0, 24.0]),
                [true, true, false],
                true,
                4,
            ),
            // High-aspect-ratio 3D hexagonal slab
            (
                [4.0, 0.0, 0.0, 2.0, 3.4641016, 0.0, 2.0, 1.1547005, 40.0],
                Some([4.0, 0.0, 0.0, 2.0, 3.4641016, 0.0, 2.0, 1.1547005, 40.0]),
                [true, true, true],
                true,
                4,
            ),
            // Orthorhombic 3D
            (
                [12.0, 0.0, 0.0, 0.0, 12.0, 0.0, 0.0, 0.0, 12.0],
                Some([12.0, 0.0, 0.0, 0.0, 12.0, 0.0, 0.0, 0.0, 12.0]),
                [true, true, true],
                true,
                3,
            ),
            // Non-PBC
            (
                [12.0, 0.0, 0.0, 0.0, 12.0, 0.0, 0.0, 0.0, 12.0],
                None,
                [false, false, false],
                false,
                0,
            ),
        ];

        for (gen_cell, cell, pbc_flags, use_pbc, search_r) in configs {
            let (numbers, positions) = gen_positions(gen_cell, &mut next_f64);
            let frame = Frame {
                numbers,
                positions,
                cell,
                pbc: pbc_flags,
                ..Frame::default()
            };
            let pbc_cell = PbcCell::from_frame(&frame, use_pbc);

            if let (Some(c), Some(pc)) = (cell, pbc_cell.as_ref()) {
                for i in 0..25 {
                    let p = frame_pos(&frame, i);
                    let q = frame_pos(&frame, i + 1);
                    let d_fast = pc.delta(p, q);
                    let fast_sq = norm_sq3(d_fast);
                    let ref_sq = brute_force_min_dist_sq(c, pbc_flags, p, q, search_r);
                    assert!(
                        (fast_sq - ref_sq).abs() < 1e-9,
                        "MIC mismatch for cell={c:?} pbc={pbc_flags:?}: fast_sq={fast_sq} vs ref_sq={ref_sq}"
                    );
                }
            }

            let radii: Vec<f64> = frame
                .numbers
                .iter()
                .map(|&z| covalent_radius(z as u8))
                .collect();
            let adj_fast = build_adjacency(&frame, 1.25, use_pbc);
            let mut adj_direct = build_adjacency_direct(&frame, &radii, 1.25, pbc_cell.as_ref());
            for nbrs in &mut adj_direct {
                nbrs.sort_unstable();
            }
            assert_eq!(adj_fast, adj_direct, "adjacency mismatch for pbc={pbc_flags:?}");

            let anchors: Vec<usize> = (0..30).map(|k| k * 3).collect();
            let radius = 3.2;
            let got = atoms_within_radius(&frame, pbc_cell.as_ref(), &anchors, radius);
            let mut expected = vec![false; frame.n_atoms()];
            for i in 0..frame.n_atoms() {
                let pi = frame_pos(&frame, i);
                for &a in &anchors {
                    let d = pair_delta(pbc_cell.as_ref(), frame_pos(&frame, a), pi);
                    if norm_sq3(d) <= radius * radius {
                        expected[i] = true;
                        break;
                    }
                }
            }
            assert_eq!(got, expected, "shell mismatch for pbc={pbc_flags:?}");
        }
    }
}
