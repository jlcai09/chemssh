use std::collections::VecDeque;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[cfg(unix)]
fn read_at_pos(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.read_at(buf, offset)
}

#[cfg(windows)]
fn read_at_pos(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_read(buf, offset)
}

#[cfg(unix)]
fn read_exact_at_pos(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.read_exact_at(buf, offset)
}

#[cfg(not(unix))]
fn read_exact_at_pos(file: &File, mut buf: &mut [u8], mut offset: u64) -> std::io::Result<()> {
    while !buf.is_empty() {
        match read_at_pos(file, buf, offset) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "failed to fill whole buffer",
                ));
            }
            Ok(n) => {
                buf = &mut buf[n..];
                offset += n as u64;
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

use strucio_core::{CancelToken, FormatKind, Frame, FrameBatchF32, MetaValue, ScanReport};

use crate::error::{AppError, AppResult};

const MAGIC: &[u8; 8] = b"FTRAJ001";
const HEADER_SIZE: usize = 64;
const CHUNK_ENTRY_SIZE: usize = 64;
const FORMAT_VERSION: u32 = 1;
const FLAG_HAS_FORCES: u32 = 1 << 0;
const FLAG_HAS_STEP: u32 = 1 << 1;
const FLAG_HAS_FMAX: u32 = 1 << 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodecId {
    QuantDelta1ShuffleZstd = 1,
    QuantDelta2ShuffleZstd = 2,
    Fp32XorShuffleZstd = 3,
    Fp64XorShuffleZstd = 4,
}

impl CodecId {
    fn from_raw(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::QuantDelta1ShuffleZstd),
            2 => Some(Self::QuantDelta2ShuffleZstd),
            3 => Some(Self::Fp32XorShuffleZstd),
            4 => Some(Self::Fp64XorShuffleZstd),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
struct ChunkEntry {
    start_frame: u64,
    n_frames: u32,
    codec_flags: u32,
    pos_offset: u64,
    pos_comp_bytes: u32,
    frc_offset: u64,
    frc_comp_bytes: u32,
}

enum CachedData {
    F32(Vec<f32>),
    F64(Vec<f64>),
}

impl CachedData {
    fn approx_bytes(&self) -> usize {
        match self {
            Self::F32(v) => v.len() * 4,
            Self::F64(v) => v.len() * 8,
        }
    }

    fn copy_row_f64(&self, off: usize, stride: usize) -> Vec<f64> {
        match self {
            Self::F32(v) => v[off..off + stride].iter().map(|&x| x as f64).collect(),
            Self::F64(v) => v[off..off + stride].to_vec(),
        }
    }

    fn copy_row_f32(&self, off: usize, stride: usize, dst: &mut [f32]) {
        match self {
            Self::F32(v) => dst.copy_from_slice(&v[off..off + stride]),
            Self::F64(v) => {
                for (d, &x) in dst.iter_mut().zip(&v[off..off + stride]) {
                    *d = x as f32;
                }
            }
        }
    }

    fn row_fmax(&self, off: usize, n_atoms: usize) -> Option<f32> {
        let mut max_sq = -1.0_f64;
        let mut has_any = false;
        match self {
            Self::F32(v) => {
                for i in 0..n_atoms {
                    let base = off + i * 3;
                    let fx = v[base] as f64;
                    let fy = v[base + 1] as f64;
                    let fz = v[base + 2] as f64;
                    let sq = fx * fx + fy * fy + fz * fz;
                    if !sq.is_finite() {
                        return None;
                    }
                    if sq > max_sq {
                        max_sq = sq;
                    }
                    has_any = true;
                }
            }
            Self::F64(v) => {
                for i in 0..n_atoms {
                    let base = off + i * 3;
                    let fx = v[base];
                    let fy = v[base + 1];
                    let fz = v[base + 2];
                    let sq = fx * fx + fy * fy + fz * fz;
                    if !sq.is_finite() {
                        return None;
                    }
                    if sq > max_sq {
                        max_sq = sq;
                    }
                    has_any = true;
                }
            }
        }
        if has_any && max_sq >= 0.0 {
            let r = max_sq.sqrt();
            r.is_finite().then_some(r as f32)
        } else {
            None
        }
    }
}

struct CachedChunk {
    chunk_idx: usize,
    pos: Arc<CachedData>,
    frc: Option<CachedData>,
    approx_bytes: usize,
}

pub struct FlashTrajReader {
    dir: PathBuf,
    n_atoms: usize,
    n_frames: usize,
    pub chunk_frames: usize,
    pos_scale: f64,
    frc_scale: f64,
    pbc: [bool; 3],
    atomic_numbers: Vec<i32>,
    flags: u32,
    chunks: Vec<ChunkEntry>,
    pos_file: File,
    frc_file: Option<File>,
    cell_file: Option<File>,
    energy_file: Option<File>,
    step_file: Option<File>,
    fmax_file: Option<File>,
    cache: Mutex<VecDeque<Arc<CachedChunk>>>,
    max_cache_chunks: usize,
    max_cache_bytes: usize,
    num_threads: usize,
}

struct WorkerScratch {
    decompressor: zstd::bulk::Decompressor<'static>,
    comp_buf: Vec<u8>,
    raw_buf: Vec<u8>,
    words32: Vec<u32>,
    words64: Vec<u64>,
}

impl WorkerScratch {
    fn new() -> AppResult<Self> {
        let decompressor = zstd::bulk::Decompressor::new()
            .map_err(|e| AppError::internal("FTRAJ_ZSTD_INIT", format!("zstd init: {e}")))?;
        Ok(Self {
            decompressor,
            comp_buf: Vec::new(),
            raw_buf: Vec::new(),
            words32: Vec::new(),
            words64: Vec::new(),
        })
    }
}

fn read_u32_le(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}

fn read_u64_le(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}

fn read_f64_le(b: &[u8], off: usize) -> f64 {
    f64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}

#[inline]
fn unzigzag(x: u32) -> u32 {
    (x >> 1) ^ 0u32.wrapping_sub(x & 1)
}

fn byte_unshuffle4(src: &[u8], total_count: usize, prefix_count: usize, dst: &mut [u32]) {
    for i in 0..prefix_count {
        let w = (src[i] as u32)
            | ((src[total_count + i] as u32) << 8)
            | ((src[2 * total_count + i] as u32) << 16)
            | ((src[3 * total_count + i] as u32) << 24);
        dst[i] = w;
    }
}

fn byte_unshuffle8(src: &[u8], total_count: usize, prefix_count: usize, dst: &mut [u64]) {
    for i in 0..prefix_count {
        let mut w = 0u64;
        for b in 0..8 {
            w |= (src[b * total_count + i] as u64) << (8 * b);
        }
        dst[i] = w;
    }
}

/// Decompress `scratch.comp_buf[..comp_len]` into `scratch.raw_buf`, unshuffle `prefix_frames * stride`
/// words, and reverse XOR / delta coding for frames `0..prefix_frames` into `scratch.words32` or
/// `scratch.words64`. Returns `(stride, prefix_count)`.
fn decode_block_prefix_words(
    comp_len: usize,
    codec: CodecId,
    n_frames: usize,
    prefix_frames: usize,
    n_atoms: usize,
    scale: f64,
    scratch: &mut WorkerScratch,
) -> AppResult<(usize, usize)> {
    let stride = n_atoms
        .checked_mul(3)
        .ok_or_else(|| AppError::bad_request("FTRAJ_OVERFLOW", "Block stride overflow"))?;
    let total_count = n_frames
        .checked_mul(stride)
        .ok_or_else(|| AppError::bad_request("FTRAJ_OVERFLOW", "Block element overflow"))?;
    let prefix_frames = prefix_frames.min(n_frames);
    let prefix_count = prefix_frames
        .checked_mul(stride)
        .ok_or_else(|| AppError::bad_request("FTRAJ_OVERFLOW", "Block prefix overflow"))?;
    let word_size = if codec == CodecId::Fp64XorShuffleZstd { 8 } else { 4 };
    let expected_bytes = total_count
        .checked_mul(word_size)
        .ok_or_else(|| AppError::bad_request("FTRAJ_OVERFLOW", "Block byte overflow"))?;

    if scratch.raw_buf.len() < expected_bytes {
        scratch.raw_buf.resize(expected_bytes, 0);
    }
    let written = scratch
        .decompressor
        .decompress_to_buffer(
            &scratch.comp_buf[..comp_len],
            &mut scratch.raw_buf[..expected_bytes],
        )
        .map_err(|e| AppError::bad_request("FTRAJ_DECODE_ERROR", format!("zstd error: {e}")))?;
    if written != expected_bytes {
        return Err(AppError::bad_request(
            "FTRAJ_CORRUPT",
            format!("Decompressed size mismatch: expected {expected_bytes}, got {written}"),
        ));
    }
    if prefix_count == 0 {
        return Ok((stride, 0));
    }
    let raw = &scratch.raw_buf[..expected_bytes];

    match codec {
        CodecId::Fp64XorShuffleZstd => {
            if scratch.words64.len() < prefix_count {
                scratch.words64.resize(prefix_count, 0);
            }
            let words = &mut scratch.words64[..prefix_count];
            byte_unshuffle8(raw, total_count, prefix_count, words);
            for t in 1..prefix_frames {
                let (prev_slice, cur_slice) = words.split_at_mut(t * stride);
                let prev = &prev_slice[(t - 1) * stride..t * stride];
                for j in 0..stride {
                    cur_slice[j] ^= prev[j];
                }
            }
        }
        CodecId::Fp32XorShuffleZstd => {
            if scratch.words32.len() < prefix_count {
                scratch.words32.resize(prefix_count, 0);
            }
            let words = &mut scratch.words32[..prefix_count];
            byte_unshuffle4(raw, total_count, prefix_count, words);
            for t in 1..prefix_frames {
                let (prev_slice, cur_slice) = words.split_at_mut(t * stride);
                let prev = &prev_slice[(t - 1) * stride..t * stride];
                for j in 0..stride {
                    cur_slice[j] ^= prev[j];
                }
            }
        }
        CodecId::QuantDelta1ShuffleZstd | CodecId::QuantDelta2ShuffleZstd => {
            if !scale.is_finite() || scale <= 0.0 {
                return Err(AppError::bad_request(
                    "FTRAJ_CORRUPT",
                    "Quantized FlashTraj block requires positive finite scale",
                ));
            }
            if scratch.words32.len() < prefix_count {
                scratch.words32.resize(prefix_count, 0);
            }
            let words = &mut scratch.words32[..prefix_count];
            byte_unshuffle4(raw, total_count, prefix_count, words);
            for j in 0..stride {
                words[j] = unzigzag(words[j]);
            }
            let is_delta2 = codec == CodecId::QuantDelta2ShuffleZstd;
            let d1_end = if is_delta2 { prefix_frames.min(2) } else { prefix_frames };
            for t in 1..d1_end {
                let (prev_slice, cur_slice) = words.split_at_mut(t * stride);
                let prev = &prev_slice[(t - 1) * stride..t * stride];
                for j in 0..stride {
                    cur_slice[j] = unzigzag(cur_slice[j]).wrapping_add(prev[j]);
                }
            }
            if is_delta2 {
                for t in 2..prefix_frames {
                    let (prev_all, cur_slice) = words.split_at_mut(t * stride);
                    let prev = &prev_all[(t - 1) * stride..t * stride];
                    let prev2 = &prev_all[(t - 2) * stride..(t - 1) * stride];
                    for j in 0..stride {
                        cur_slice[j] = unzigzag(cur_slice[j])
                            .wrapping_add(prev[j].wrapping_mul(2))
                            .wrapping_sub(prev2[j]);
                    }
                }
            }
        }
    }
    Ok((stride, prefix_count))
}

fn decode_block_cached(
    comp_len: usize,
    codec: CodecId,
    n_frames: usize,
    n_atoms: usize,
    scale: f64,
    scratch: &mut WorkerScratch,
) -> AppResult<CachedData> {
    let (_stride, total_count) =
        decode_block_prefix_words(comp_len, codec, n_frames, n_frames, n_atoms, scale, scratch)?;
    match codec {
        CodecId::Fp64XorShuffleZstd => {
            let out = scratch.words64[..total_count]
                .iter()
                .map(|&w| f64::from_bits(w))
                .collect();
            Ok(CachedData::F64(out))
        }
        CodecId::Fp32XorShuffleZstd => {
            let out = scratch.words32[..total_count]
                .iter()
                .map(|&w| f32::from_bits(w))
                .collect();
            Ok(CachedData::F32(out))
        }
        CodecId::QuantDelta1ShuffleZstd | CodecId::QuantDelta2ShuffleZstd => {
            let inv_scale = 1.0 / scale;
            let out = scratch.words32[..total_count]
                .iter()
                .map(|&w| (w as i32 as f64) * inv_scale)
                .collect();
            Ok(CachedData::F64(out))
        }
    }
}

fn copy_decoded_row_f32(
    codec: CodecId,
    scale: f64,
    scratch: &WorkerScratch,
    off: usize,
    stride: usize,
    dst: &mut [f32],
) {
    match codec {
        CodecId::Fp64XorShuffleZstd => {
            for (d, &w) in dst.iter_mut().zip(&scratch.words64[off..off + stride]) {
                *d = f64::from_bits(w) as f32;
            }
        }
        CodecId::Fp32XorShuffleZstd => {
            for (d, &w) in dst.iter_mut().zip(&scratch.words32[off..off + stride]) {
                *d = f32::from_bits(w);
            }
        }
        CodecId::QuantDelta1ShuffleZstd | CodecId::QuantDelta2ShuffleZstd => {
            let inv_scale = 1.0 / scale;
            for (d, &w) in dst.iter_mut().zip(&scratch.words32[off..off + stride]) {
                *d = ((w as i32 as f64) * inv_scale) as f32;
            }
        }
    }
}

fn decoded_row_fmax(
    codec: CodecId,
    scale: f64,
    scratch: &WorkerScratch,
    off: usize,
    n_atoms: usize,
) -> Option<f32> {
    let mut max_sq = -1.0_f64;
    let mut has_any = false;
    match codec {
        CodecId::Fp64XorShuffleZstd => {
            for i in 0..n_atoms {
                let b = off + i * 3;
                let fx = f64::from_bits(scratch.words64[b]);
                let fy = f64::from_bits(scratch.words64[b + 1]);
                let fz = f64::from_bits(scratch.words64[b + 2]);
                let sq = fx * fx + fy * fy + fz * fz;
                if !sq.is_finite() {
                    return None;
                }
                if sq > max_sq {
                    max_sq = sq;
                }
                has_any = true;
            }
        }
        CodecId::Fp32XorShuffleZstd => {
            for i in 0..n_atoms {
                let b = off + i * 3;
                let fx = f32::from_bits(scratch.words32[b]) as f64;
                let fy = f32::from_bits(scratch.words32[b + 1]) as f64;
                let fz = f32::from_bits(scratch.words32[b + 2]) as f64;
                let sq = fx * fx + fy * fy + fz * fz;
                if !sq.is_finite() {
                    return None;
                }
                if sq > max_sq {
                    max_sq = sq;
                }
                has_any = true;
            }
        }
        CodecId::QuantDelta1ShuffleZstd | CodecId::QuantDelta2ShuffleZstd => {
            let inv_scale = 1.0 / scale;
            for i in 0..n_atoms {
                let b = off + i * 3;
                let fx = (scratch.words32[b] as i32 as f64) * inv_scale;
                let fy = (scratch.words32[b + 1] as i32 as f64) * inv_scale;
                let fz = (scratch.words32[b + 2] as i32 as f64) * inv_scale;
                let sq = fx * fx + fy * fy + fz * fz;
                if !sq.is_finite() {
                    return None;
                }
                if sq > max_sq {
                    max_sq = sq;
                }
                has_any = true;
            }
        }
    }
    if has_any && max_sq >= 0.0 {
        let r = max_sq.sqrt();
        r.is_finite().then_some(r as f32)
    } else {
        None
    }
}

impl FlashTrajReader {
    pub fn open(
        dir: &Path,
        max_cache_chunks: usize,
        max_cache_mb: usize,
        num_threads: usize,
    ) -> AppResult<Self> {
        let mut hdr_bytes = Vec::new();
        File::open(dir.join("header.bin"))
            .map_err(|e| AppError::not_found("FTRAJ_HEADER_MISSING", format!("header.bin: {e}")))?
            .read_to_end(&mut hdr_bytes)?;
        if hdr_bytes.len() < HEADER_SIZE || &hdr_bytes[0..8] != MAGIC {
            return Err(AppError::bad_request("FTRAJ_INVALID", "Invalid FlashTraj header magic"));
        }
        let version = read_u32_le(&hdr_bytes, 8);
        if version != FORMAT_VERSION {
            return Err(AppError::bad_request(
                "FTRAJ_UNSUPPORTED_VERSION",
                format!("Unsupported FlashTraj version: {version}"),
            ));
        }
        let flags = read_u32_le(&hdr_bytes, 12);
        let n_atoms = read_u32_le(&hdr_bytes, 16) as usize;
        let chunk_frames = (read_u32_le(&hdr_bytes, 20) as usize).max(1);
        let pos_scale = read_f64_le(&hdr_bytes, 24);
        let frc_scale = read_f64_le(&hdr_bytes, 32);
        let pbc = [hdr_bytes[48] != 0, hdr_bytes[49] != 0, hdr_bytes[50] != 0];

        if hdr_bytes.len() < HEADER_SIZE + n_atoms {
            return Err(AppError::bad_request("FTRAJ_CORRUPT", "Truncated atomic numbers in header.bin"));
        }
        let atomic_numbers: Vec<i32> = hdr_bytes[HEADER_SIZE..HEADER_SIZE + n_atoms]
            .iter()
            .map(|&z| z as i32)
            .collect();

        let pos_file = File::open(dir.join("pos.bin"))
            .map_err(|e| AppError::not_found("FTRAJ_POS_MISSING", format!("pos.bin: {e}")))?;
        let pos_file_len = pos_file
            .metadata()
            .map_err(|e| AppError::internal("FTRAJ_IO_ERROR", format!("pos.bin metadata: {e}")))?
            .len();
        let frc_file = if (flags & FLAG_HAS_FORCES) != 0 {
            File::open(dir.join("forces.bin")).ok()
        } else {
            None
        };
        let frc_file_len = frc_file
            .as_ref()
            .and_then(|f| f.metadata().ok().map(|m| m.len()));
        let cell_file = File::open(dir.join("cell.f32")).ok();
        let energy_file = File::open(dir.join("energy.f64")).ok();
        let step_file = if (flags & FLAG_HAS_STEP) != 0 {
            File::open(dir.join("step.i64")).ok()
        } else {
            None
        };
        let fmax_file = if (flags & FLAG_HAS_FMAX) != 0 {
            File::open(dir.join("fmax.f32")).ok()
        } else {
            None
        };

        let mut idx_bytes = Vec::new();
        File::open(dir.join("chunks.idx"))
            .map_err(|e| AppError::not_found("FTRAJ_INDEX_MISSING", format!("chunks.idx: {e}")))?
            .read_to_end(&mut idx_bytes)?;
        if idx_bytes.len() % CHUNK_ENTRY_SIZE != 0 {
            return Err(AppError::bad_request(
                "FTRAJ_INDEX_INVALID",
                "chunks.idx length is not a multiple of 64 bytes",
            ));
        }
        let n_chunks = idx_bytes.len() / CHUNK_ENTRY_SIZE;
        let mut chunks = Vec::with_capacity(n_chunks);
        let mut prev_end = 0u64;
        for c in 0..n_chunks {
            let base = c * CHUNK_ENTRY_SIZE;
            let entry = ChunkEntry {
                start_frame: read_u64_le(&idx_bytes, base + 8),
                n_frames: read_u32_le(&idx_bytes, base + 16),
                codec_flags: read_u32_le(&idx_bytes, base + 20),
                pos_offset: read_u64_le(&idx_bytes, base + 24),
                pos_comp_bytes: read_u32_le(&idx_bytes, base + 32),
                frc_offset: read_u64_le(&idx_bytes, base + 40),
                frc_comp_bytes: read_u32_le(&idx_bytes, base + 48),
            };
            if entry.n_frames == 0 {
                return Err(AppError::bad_request(
                    "FTRAJ_INDEX_INVALID",
                    format!("chunk {c} has zero frames"),
                ));
            }
            if entry.start_frame < prev_end {
                return Err(AppError::bad_request(
                    "FTRAJ_INDEX_INVALID",
                    format!("chunk {c} overlaps or is out of order"),
                ));
            }
            let end = entry.start_frame.checked_add(entry.n_frames as u64).ok_or_else(|| {
                AppError::bad_request("FTRAJ_INDEX_OVERFLOW", format!("chunk {c} end overflows"))
            })?;
            let _ = usize::try_from(end).map_err(|_| {
                AppError::bad_request("FTRAJ_INDEX_OVERFLOW", format!("chunk {c} end exceeds usize"))
            })?;
            let pos_end = entry
                .pos_offset
                .checked_add(entry.pos_comp_bytes as u64)
                .ok_or_else(|| {
                    AppError::bad_request(
                        "FTRAJ_INDEX_OVERFLOW",
                        format!("chunk {c} pos range overflows"),
                    )
                })?;
            if pos_end > pos_file_len {
                return Err(AppError::bad_request(
                    "FTRAJ_INDEX_INVALID",
                    format!("chunk {c} pos range exceeds pos.bin"),
                ));
            }
            if let Some(flen) = frc_file_len
                && entry.frc_comp_bytes > 0
            {
                let frc_end = entry
                    .frc_offset
                    .checked_add(entry.frc_comp_bytes as u64)
                    .ok_or_else(|| {
                        AppError::bad_request(
                            "FTRAJ_INDEX_OVERFLOW",
                            format!("chunk {c} forces range overflows"),
                        )
                    })?;
                if frc_end > flen {
                    return Err(AppError::bad_request(
                        "FTRAJ_INDEX_INVALID",
                        format!("chunk {c} forces range exceeds forces.bin"),
                    ));
                }
            }
            prev_end = end;
            chunks.push(entry);
        }
        let n_frames = usize::try_from(prev_end).map_err(|_| {
            AppError::bad_request("FTRAJ_INDEX_OVERFLOW", "trajectory frame count exceeds usize")
        })?;

        Ok(Self {
            dir: dir.to_path_buf(),
            n_atoms,
            n_frames,
            chunk_frames,
            pos_scale,
            frc_scale,
            pbc,
            atomic_numbers,
            flags,
            chunks,
            pos_file,
            frc_file,
            cell_file,
            energy_file,
            step_file,
            fmax_file,
            cache: Mutex::new(VecDeque::new()),
            max_cache_chunks: max_cache_chunks.max(1),
            max_cache_bytes: max_cache_mb.max(4) * 1024 * 1024,
            num_threads: num_threads.max(1),
        })
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }

    pub fn format(&self) -> FormatKind {
        FormatKind::FlashTraj
    }

    pub fn len(&self) -> usize {
        self.n_frames
    }

    pub fn n_atoms(&self) -> usize {
        self.n_atoms
    }

    pub fn report(&self) -> Option<&ScanReport> {
        None
    }

    fn find_chunk(&self, frame_idx: usize) -> AppResult<(usize, usize)> {
        if frame_idx >= self.n_frames {
            return Err(AppError::not_found(
                "FRAME_INDEX_OUT_OF_RANGE",
                format!("Frame index is outside range: {frame_idx} ({})", self.n_frames),
            ));
        }
        let target = frame_idx as u64;
        let idx = self
            .chunks
            .binary_search_by(|c| {
                let end = c.start_frame.checked_add(c.n_frames as u64).unwrap_or(u64::MAX);
                if target < c.start_frame {
                    std::cmp::Ordering::Greater
                } else if target >= end {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .map_err(|_| AppError::bad_request("FTRAJ_INDEX_GAP", "Frame not covered by chunk index"))?;
        let local = (target - self.chunks[idx].start_frame) as usize;
        Ok((idx, local))
    }

    fn read_cell_f32(&self, frame_idx: usize, dst: &mut [f32]) {
        if let Some(ref f) = self.cell_file {
            let mut buf = [0u8; 36];
            if read_exact_at_pos(f, &mut buf, (frame_idx as u64) * 36).is_ok() {
                for i in 0..9 {
                    dst[i] = f32::from_le_bytes(buf[i * 4..(i + 1) * 4].try_into().unwrap());
                }
                return;
            }
        }
        dst.fill(0.0);
    }

    fn read_energy_f32(&self, frame_idx: usize) -> f32 {
        self.energy_file
            .as_ref()
            .and_then(|f| {
                let mut buf = [0u8; 8];
                read_exact_at_pos(f, &mut buf, (frame_idx as u64) * 8).ok()?;
                let v = f64::from_le_bytes(buf);
                v.is_finite().then_some(v as f32)
            })
            .unwrap_or(f32::NAN)
    }

    fn read_fmax_f32(&self, frame_idx: usize) -> f32 {
        self.fmax_file
            .as_ref()
            .and_then(|f| {
                let mut buf = [0u8; 4];
                read_exact_at_pos(f, &mut buf, (frame_idx as u64) * 4).ok()?;
                let v = f32::from_le_bytes(buf);
                v.is_finite().then_some(v)
            })
            .unwrap_or(f32::NAN)
    }

    fn load_chunk(&self, chunk_idx: usize, load_forces: bool) -> AppResult<Arc<CachedChunk>> {
        let entry = &self.chunks[chunk_idx];
        let want_forces = load_forces && self.frc_file.is_some() && entry.frc_comp_bytes > 0;
        let existing_pos = {
            let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = cache.iter().find(|c| c.chunk_idx == chunk_idx) {
                if !want_forces || existing.frc.is_some() {
                    return Ok(Arc::clone(existing));
                }
                Some(Arc::clone(&existing.pos))
            } else {
                None
            }
        };

        let mut scratch = WorkerScratch::new()?;
        let pos = match existing_pos {
            Some(pos) => pos,
            None => {
                let pos_codec =
                    CodecId::from_raw((entry.codec_flags & 0x0f) as u8).ok_or_else(|| {
                        AppError::bad_request(
                            "FTRAJ_UNSUPPORTED_CODEC",
                            "Unsupported FlashTraj position codec",
                        )
                    })?;
                let pos_len = entry.pos_comp_bytes as usize;
                scratch.comp_buf.resize(pos_len, 0);
                read_exact_at_pos(&self.pos_file, &mut scratch.comp_buf, entry.pos_offset)
                    .map_err(|e| AppError::internal("FTRAJ_IO_ERROR", format!("pos.bin read: {e}")))?;
                Arc::new(decode_block_cached(
                    pos_len,
                    pos_codec,
                    entry.n_frames as usize,
                    self.n_atoms,
                    self.pos_scale,
                    &mut scratch,
                )?)
            }
        };

        let frc = if want_forces {
            if let Some(ref ffile) = self.frc_file {
                if let Some(frc_codec) = CodecId::from_raw(((entry.codec_flags >> 4) & 0x0f) as u8)
                {
                    let frc_len = entry.frc_comp_bytes as usize;
                    scratch.comp_buf.resize(frc_len, 0);
                    read_exact_at_pos(ffile, &mut scratch.comp_buf, entry.frc_offset).map_err(
                        |e| AppError::internal("FTRAJ_IO_ERROR", format!("forces.bin read: {e}")),
                    )?;
                    Some(decode_block_cached(
                        frc_len,
                        frc_codec,
                        entry.n_frames as usize,
                        self.n_atoms,
                        self.frc_scale,
                        &mut scratch,
                    )?)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        let approx_bytes =
            pos.approx_bytes() + frc.as_ref().map(CachedData::approx_bytes).unwrap_or(0);
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos_idx) = cache.iter().position(|c| c.chunk_idx == chunk_idx) {
            if !want_forces || cache[pos_idx].frc.is_some() {
                return Ok(Arc::clone(&cache[pos_idx]));
            }
            let arc = Arc::new(CachedChunk {
                chunk_idx,
                pos,
                frc,
                approx_bytes,
            });
            cache[pos_idx] = Arc::clone(&arc);
            while cache.len() > 1
                && cache.iter().map(|c| c.approx_bytes).sum::<usize>() > self.max_cache_bytes
            {
                if cache.front().map(|c| c.chunk_idx) == Some(chunk_idx) {
                    if let Some(front) = cache.pop_front() {
                        cache.push_back(front);
                    }
                } else {
                    cache.pop_front();
                }
            }
            return Ok(arc);
        }
        let arc = Arc::new(CachedChunk {
            chunk_idx,
            pos,
            frc,
            approx_bytes,
        });
        cache.push_back(Arc::clone(&arc));
        while cache.len() > self.max_cache_chunks
            || (cache.len() > 1
                && cache.iter().map(|c| c.approx_bytes).sum::<usize>() > self.max_cache_bytes)
        {
            cache.pop_front();
        }
        Ok(arc)
    }

    fn build_frame_from_chunk(
        &self,
        frame_idx: usize,
        local: usize,
        chunk: &CachedChunk,
        include_forces: bool,
    ) -> AppResult<Frame> {
        let stride = self.n_atoms * 3;
        let off = local * stride;
        let positions = chunk.pos.copy_row_f64(off, stride);
        let forces = if include_forces {
            chunk.frc.as_ref().map(|v| v.copy_row_f64(off, stride))
        } else {
            None
        };

        let cell = self.cell_file.as_ref().and_then(|f| {
            let mut buf = [0u8; 36];
            read_exact_at_pos(f, &mut buf, (frame_idx as u64) * 36).ok()?;
            let mut c = [0.0f64; 9];
            for i in 0..9 {
                c[i] = f32::from_le_bytes(buf[i * 4..(i + 1) * 4].try_into().unwrap()) as f64;
            }
            Some(c)
        });

        let energy = self.energy_file.as_ref().and_then(|f| {
            let mut buf = [0u8; 8];
            read_exact_at_pos(f, &mut buf, (frame_idx as u64) * 8).ok()?;
            let v = f64::from_le_bytes(buf);
            v.is_finite().then_some(v)
        });

        let mut frame = Frame::new(self.atomic_numbers.clone(), positions)?;
        frame.cell = cell;
        frame.pbc = self.pbc;
        frame.energy = energy;
        frame.forces = forces;
        if let Some(ref f) = self.step_file {
            let mut buf = [0u8; 8];
            if read_exact_at_pos(f, &mut buf, (frame_idx as u64) * 8).is_ok() {
                frame
                    .info
                    .insert("step".to_string(), MetaValue::Int(i64::from_le_bytes(buf)));
            }
        }
        let _ = self.flags;
        Ok(frame)
    }

    pub fn read_frame(&self, frame_idx: usize) -> AppResult<Frame> {
        let (chunk_idx, local) = self.find_chunk(frame_idx)?;
        let chunk = self.load_chunk(chunk_idx, true)?;
        self.build_frame_from_chunk(frame_idx, local, &chunk, true)
    }

    /// Reads a frame for preview without decoding `forces.bin` when `fmax.f32` already supplies
    /// a finite `fmax` value (or no forces exist).
    pub fn read_frame_for_preview(&self, frame_idx: usize) -> AppResult<(Frame, Option<f64>)> {
        let (chunk_idx, local) = self.find_chunk(frame_idx)?;
        let sidecar_fmax = if self.fmax_file.is_some() {
            let v = self.read_fmax_f32(frame_idx);
            v.is_finite().then_some(v as f64)
        } else {
            None
        };
        let need_forces = sidecar_fmax.is_none()
            && self.frc_file.is_some()
            && self.chunks[chunk_idx].frc_comp_bytes > 0;
        let chunk = self.load_chunk(chunk_idx, need_forces)?;
        let frame = self.build_frame_from_chunk(frame_idx, local, &chunk, need_forces)?;
        let fmax = sidecar_fmax.or_else(|| frame.fmax(true).filter(|v| v.is_finite()));
        Ok((frame, fmax))
    }

    /// Fast parallel batch reader producing a fixed-topology `FrameBatchF32`.
    ///
    /// Optimizations for sparse-stride streaming:
    /// - Only unshuffles and delta/XOR-decodes `0..=max_local` per chunk (`prefix_count`).
    /// - Reuses a per-worker `zstd::bulk::Decompressor` and scratch buffers.
    /// - Outputs `f32` directly without widening chunks to `Vec<f64>`.
    /// - Skips `step.i64`, skips `forces.bin` when `fmax.f32` exists (or no forces),
    ///   and avoids thrashing the chunk LRU cache on multi-chunk sparse batches.
    /// - Decodes distinct chunk groups in parallel across `self.num_threads` scoped threads.
    pub fn read_batch_f32(&self, indices: &[usize]) -> AppResult<FrameBatchF32> {
        let count = indices.len();
        if count == 0 {
            return Ok(FrameBatchF32 {
                count: 0,
                n_atoms: self.n_atoms,
                positions: Vec::new(),
                cells: Vec::new(),
                tags: None,
                fixed_mask: None,
                energy: Vec::new(),
                fmax: Vec::new(),
                numbers: self.atomic_numbers.clone(),
                pbc: self.pbc,
            });
        }

        let stride = self
            .n_atoms
            .checked_mul(3)
            .ok_or_else(|| AppError::bad_request("FTRAJ_OVERFLOW", "Stride overflow"))?;
        let total_pos = count
            .checked_mul(stride)
            .ok_or_else(|| AppError::bad_request("FTRAJ_OVERFLOW", "Batch positions overflow"))?;
        let total_cells = count
            .checked_mul(9)
            .ok_or_else(|| AppError::bad_request("FTRAJ_OVERFLOW", "Batch cells overflow"))?;

        // Partition consecutive frames that share the same chunk into disjoint contiguous groups.
        struct ChunkGroup {
            chunk_idx: usize,
            max_local: usize,
            frames: Vec<(usize, usize)>, // (frame_idx, local_idx)
        }
        let mut groups: Vec<ChunkGroup> = Vec::new();
        for &frame_idx in indices {
            let (chunk_idx, local_idx) = self.find_chunk(frame_idx)?;
            if let Some(last) = groups.last_mut()
                && last.chunk_idx == chunk_idx
            {
                if local_idx > last.max_local {
                    last.max_local = local_idx;
                }
                last.frames.push((frame_idx, local_idx));
            } else {
                groups.push(ChunkGroup {
                    chunk_idx,
                    max_local: local_idx,
                    frames: vec![(frame_idx, local_idx)],
                });
            }
        }

        let mut positions = vec![0.0f32; total_pos];
        let mut cells = vec![0.0f32; total_cells];
        let mut energy = vec![f32::NAN; count];
        let mut fmax = vec![f32::NAN; count];

        // Split output buffers into disjoint per-group slices (zero unsafe, zero extra copies).
        struct GroupTask<'a> {
            group: &'a ChunkGroup,
            pos_out: &'a mut [f32],
            cell_out: &'a mut [f32],
            energy_out: &'a mut [f32],
            fmax_out: &'a mut [f32],
        }
        let mut tasks = Vec::with_capacity(groups.len());
        let mut pos_rem = positions.as_mut_slice();
        let mut cell_rem = cells.as_mut_slice();
        let mut e_rem = energy.as_mut_slice();
        let mut f_rem = fmax.as_mut_slice();
        for group in &groups {
            let len = group.frames.len();
            let (p_head, p_tail) = pos_rem.split_at_mut(len * stride);
            let (c_head, c_tail) = cell_rem.split_at_mut(len * 9);
            let (e_head, e_tail) = e_rem.split_at_mut(len);
            let (f_head, f_tail) = f_rem.split_at_mut(len);
            pos_rem = p_tail;
            cell_rem = c_tail;
            e_rem = e_tail;
            f_rem = f_tail;
            tasks.push(GroupTask {
                group,
                pos_out: p_head,
                cell_out: c_head,
                energy_out: e_head,
                fmax_out: f_head,
            });
        }

        let has_fmax_col = self.fmax_file.is_some();
        let need_forces_for_fmax = !has_fmax_col && self.frc_file.is_some();

        // Serve any already-cached chunks immediately (via cloned Arc) and collect misses.
        let mut hits: Vec<(GroupTask<'_>, Arc<CachedChunk>)> = Vec::new();
        let mut missing: Vec<GroupTask<'_>> = Vec::new();
        {
            let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            for task in tasks {
                if let Some(cached) = cache.iter().find(|c| c.chunk_idx == task.group.chunk_idx) {
                    hits.push((task, Arc::clone(cached)));
                } else {
                    missing.push(task);
                }
            }
        }
        let fill_from_cached = |task: GroupTask<'_>, cached: &CachedChunk| {
            for (slot, &(frame_idx, local_idx)) in task.group.frames.iter().enumerate() {
                let off = local_idx * stride;
                cached.pos.copy_row_f32(
                    off,
                    stride,
                    &mut task.pos_out[slot * stride..(slot + 1) * stride],
                );
                self.read_cell_f32(frame_idx, &mut task.cell_out[slot * 9..(slot + 1) * 9]);
                task.energy_out[slot] = self.read_energy_f32(frame_idx);
                let sidecar_fm = if has_fmax_col {
                    let v = self.read_fmax_f32(frame_idx);
                    v.is_finite().then_some(v)
                } else {
                    None
                };
                task.fmax_out[slot] = sidecar_fm
                    .or_else(|| cached.frc.as_ref().and_then(|frc| frc.row_fmax(off, self.n_atoms)))
                    .unwrap_or(f32::NAN);
            }
        };
        let group_needs_forces = |group: &ChunkGroup| -> bool {
            let entry = &self.chunks[group.chunk_idx];
            if self.frc_file.is_none() || entry.frc_comp_bytes == 0 {
                return false;
            }
            if !has_fmax_col {
                return true;
            }
            group
                .frames
                .iter()
                .any(|&(frame_idx, _)| !self.read_fmax_f32(frame_idx).is_finite())
        };
        for (task, cached) in hits {
            let cached = if cached.frc.is_none() && group_needs_forces(task.group) {
                self.load_chunk(task.group.chunk_idx, true)?
            } else {
                cached
            };
            fill_from_cached(task, &cached);
        }

        // Single uncached chunk: populate the LRU cache so repeated preview/frame hits stay warm.
        if missing.len() == 1 && self.max_cache_chunks > 0 {
            let task = missing.pop().unwrap();
            let load_forces = group_needs_forces(task.group);
            let cached = self.load_chunk(task.group.chunk_idx, load_forces)?;
            fill_from_cached(task, &cached);
        } else if !missing.is_empty() {
            // Multi-chunk sparse batch: bypass LRU cache, prefix-decode each chunk in parallel.
            let n_workers = self.num_threads.min(missing.len()).max(1);
            let process_task = |task: &mut GroupTask<'_>, scratch: &mut WorkerScratch| -> AppResult<()> {
                let entry = &self.chunks[task.group.chunk_idx];
                let pos_codec = CodecId::from_raw((entry.codec_flags & 0x0f) as u8).ok_or_else(|| {
                    AppError::bad_request(
                        "FTRAJ_UNSUPPORTED_CODEC",
                        "Unsupported FlashTraj position codec",
                    )
                })?;
                let prefix_frames = (task.group.max_local + 1).min(entry.n_frames as usize);

                let pos_len = entry.pos_comp_bytes as usize;
                scratch.comp_buf.resize(pos_len, 0);
                read_exact_at_pos(&self.pos_file, &mut scratch.comp_buf, entry.pos_offset)
                    .map_err(|e| AppError::internal("FTRAJ_IO_ERROR", format!("pos.bin read: {e}")))?;
                let (dec_stride, _) = decode_block_prefix_words(
                    pos_len,
                    pos_codec,
                    entry.n_frames as usize,
                    prefix_frames,
                    self.n_atoms,
                    self.pos_scale,
                    scratch,
                )?;
                let mut missing_sidecar_fmax = false;
                for (slot, &(frame_idx, local_idx)) in task.group.frames.iter().enumerate() {
                    let off = local_idx * dec_stride;
                    copy_decoded_row_f32(
                        pos_codec,
                        self.pos_scale,
                        scratch,
                        off,
                        dec_stride,
                        &mut task.pos_out[slot * stride..(slot + 1) * stride],
                    );
                    self.read_cell_f32(frame_idx, &mut task.cell_out[slot * 9..(slot + 1) * 9]);
                    task.energy_out[slot] = self.read_energy_f32(frame_idx);
                    if has_fmax_col {
                        let fm = self.read_fmax_f32(frame_idx);
                        task.fmax_out[slot] = fm;
                        if !fm.is_finite() {
                            missing_sidecar_fmax = true;
                        }
                    }
                }

                if (need_forces_for_fmax || missing_sidecar_fmax)
                    && let Some(ref ffile) = self.frc_file
                    && entry.frc_comp_bytes > 0
                    && let Some(frc_codec) = CodecId::from_raw(((entry.codec_flags >> 4) & 0x0f) as u8)
                {
                    let frc_len = entry.frc_comp_bytes as usize;
                    scratch.comp_buf.resize(frc_len, 0);
                    read_exact_at_pos(ffile, &mut scratch.comp_buf, entry.frc_offset)
                        .map_err(|e| AppError::internal("FTRAJ_IO_ERROR", format!("forces.bin read: {e}")))?;
                    let (f_stride, _) = decode_block_prefix_words(
                        frc_len,
                        frc_codec,
                        entry.n_frames as usize,
                        prefix_frames,
                        self.n_atoms,
                        self.frc_scale,
                        scratch,
                    )?;
                    for (slot, &(_frame_idx, local_idx)) in task.group.frames.iter().enumerate() {
                        if has_fmax_col && task.fmax_out[slot].is_finite() {
                            continue;
                        }
                        task.fmax_out[slot] = decoded_row_fmax(
                            frc_codec,
                            self.frc_scale,
                            scratch,
                            local_idx * f_stride,
                            self.n_atoms,
                        )
                        .unwrap_or(f32::NAN);
                    }
                }
                Ok(())
            };

            if n_workers == 1 {
                let mut scratch = WorkerScratch::new()?;
                for task in &mut missing {
                    process_task(task, &mut scratch)?;
                }
            } else {
                let per_worker = missing.len().div_ceil(n_workers);
                let results: Vec<AppResult<()>> = std::thread::scope(|scope| {
                    let handles: Vec<_> = missing
                        .chunks_mut(per_worker)
                        .map(|slice| {
                            scope.spawn(move || -> AppResult<()> {
                                let mut scratch = WorkerScratch::new()?;
                                for task in slice {
                                    process_task(task, &mut scratch)?;
                                }
                                Ok(())
                            })
                        })
                        .collect();
                    handles
                        .into_iter()
                        .map(|h| {
                            h.join().unwrap_or_else(|_| {
                                Err(AppError::internal(
                                    "FTRAJ_WORKER_PANIC",
                                    "FlashTraj decode worker panicked",
                                ))
                            })
                        })
                        .collect()
                });
                for res in results {
                    res?;
                }
            }
        }

        Ok(FrameBatchF32 {
            count,
            n_atoms: self.n_atoms,
            positions,
            cells,
            tags: None,
            fixed_mask: None,
            energy,
            fmax,
            numbers: self.atomic_numbers.clone(),
            pbc: self.pbc,
        })
    }

    pub fn energies(&self) -> Vec<Option<f64>> {
        let mut energies = vec![None; self.n_frames];
        if let Some(ref f) = self.energy_file {
            let mut raw = vec![0u8; self.n_frames * 8];
            let mut off = 0usize;
            while off < raw.len() {
                match read_at_pos(f, &mut raw[off..], off as u64) {
                    Ok(0) => break,
                    Ok(n) => off += n,
                    Err(_) => break,
                }
            }
            let n = (off / 8).min(self.n_frames);
            for i in 0..n {
                let v = f64::from_le_bytes(raw[i * 8..(i + 1) * 8].try_into().unwrap());
                if v.is_finite() {
                    energies[i] = Some(v);
                }
            }
        }
        energies
    }

    pub fn fmax_all(&self) -> Vec<Option<f64>> {
        self.fmax_all_with_cancel(None)
    }

    pub fn fmax_all_with_cancel(&self, cancel: Option<&CancelToken>) -> Vec<Option<f64>> {
        let mut fmax = vec![None; self.n_frames];
        let mut filled = 0usize;
        if let Some(ref f) = self.fmax_file {
            let mut raw = vec![0u8; self.n_frames * 4];
            let mut off = 0usize;
            while off < raw.len() {
                match read_at_pos(f, &mut raw[off..], off as u64) {
                    Ok(0) => break,
                    Ok(n) => off += n,
                    Err(_) => break,
                }
            }
            let n = (off / 4).min(self.n_frames);
            for i in 0..n {
                let v = f32::from_le_bytes(raw[i * 4..(i + 1) * 4].try_into().unwrap()) as f64;
                if v.is_finite() {
                    fmax[i] = Some(v);
                    filled += 1;
                }
            }
        }
        // Fall back to computing per-frame max force norm from forces.bin when fmax.f32 is missing.
        if filled < self.n_frames
            && let Some(ref frc_file) = self.frc_file
            && self.n_atoms > 0
            && let Some(stride) = self.n_atoms.checked_mul(3)
        {
            let mut scratch = WorkerScratch::new().ok();
            for (chunk_idx, entry) in self.chunks.iter().enumerate() {
                if let Some(tok) = cancel
                    && tok.is_cancelled()
                {
                    break;
                }
                let start = entry.start_frame as usize;
                let count = entry.n_frames as usize;
                let end = start.saturating_add(count).min(self.n_frames);
                if start >= end {
                    continue;
                }
                let any_missing = fmax[start..end].iter().any(Option::is_none);
                if !any_missing {
                    continue;
                }
                let cached_frc = {
                    let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                    cache
                        .iter()
                        .find(|c| c.chunk_idx == chunk_idx && c.frc.is_some())
                        .cloned()
                };
                if let Some(cached) = cached_frc {
                    if let Some(ref frc) = cached.frc {
                        for local in 0..(end - start) {
                            if fmax[start + local].is_none()
                                && let Some(v) = frc.row_fmax(local * stride, self.n_atoms)
                                && v.is_finite()
                            {
                                fmax[start + local] = Some(v as f64);
                            }
                        }
                    }
                    continue;
                }
                if entry.frc_comp_bytes == 0 {
                    continue;
                }
                let Some(frc_codec) = CodecId::from_raw(((entry.codec_flags >> 4) & 0x0f) as u8) else {
                    continue;
                };
                let Some(ref mut sc) = scratch else {
                    continue;
                };
                let frc_len = entry.frc_comp_bytes as usize;
                sc.comp_buf.resize(frc_len, 0);
                if read_exact_at_pos(frc_file, &mut sc.comp_buf, entry.frc_offset).is_err() {
                    continue;
                }
                if let Ok((dec_stride, _)) = decode_block_prefix_words(
                    frc_len,
                    frc_codec,
                    count,
                    end - start,
                    self.n_atoms,
                    self.frc_scale,
                    sc,
                ) {
                    for local in 0..(end - start) {
                        if fmax[start + local].is_none()
                            && let Some(v) = decoded_row_fmax(
                                frc_codec,
                                self.frc_scale,
                                sc,
                                local * dec_stride,
                                self.n_atoms,
                            )
                            && v.is_finite()
                        {
                            fmax[start + local] = Some(v as f64);
                        }
                    }
                }
            }
        }
        fmax
    }

    pub fn path_ref(&self) -> &Path {
        &self.dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn byte_shuffle4(words: &[u32]) -> Vec<u8> {
        let n = words.len();
        let mut out = vec![0u8; n * 4];
        for (i, &w) in words.iter().enumerate() {
            out[i] = w as u8;
            out[n + i] = (w >> 8) as u8;
            out[2 * n + i] = (w >> 16) as u8;
            out[3 * n + i] = (w >> 24) as u8;
        }
        out
    }

    fn byte_shuffle8(words: &[u64]) -> Vec<u8> {
        let n = words.len();
        let mut out = vec![0u8; n * 8];
        for (i, &w) in words.iter().enumerate() {
            for b in 0..8 {
                out[b * n + i] = (w >> (8 * b)) as u8;
            }
        }
        out
    }

    fn zigzag(x: u32) -> u32 {
        (x << 1) ^ ((x as i32 >> 31) as u32)
    }

    fn encode_fp32_xor_chunk(frames: &[Vec<f32>], stride: usize) -> Vec<u8> {
        let n_frames = frames.len();
        let mut words = Vec::with_capacity(n_frames * stride);
        for t in 0..n_frames {
            for j in 0..stride {
                let cur = frames[t][j].to_bits();
                let w = if t == 0 {
                    cur
                } else {
                    cur ^ frames[t - 1][j].to_bits()
                };
                words.push(w);
            }
        }
        let shuffled = byte_shuffle4(&words);
        zstd::bulk::compress(&shuffled, 1).unwrap()
    }

    fn encode_fp64_xor_chunk(frames: &[Vec<f64>], stride: usize) -> Vec<u8> {
        let n_frames = frames.len();
        let mut words = Vec::with_capacity(n_frames * stride);
        for t in 0..n_frames {
            for j in 0..stride {
                let cur = frames[t][j].to_bits();
                let w = if t == 0 {
                    cur
                } else {
                    cur ^ frames[t - 1][j].to_bits()
                };
                words.push(w);
            }
        }
        let shuffled = byte_shuffle8(&words);
        zstd::bulk::compress(&shuffled, 1).unwrap()
    }

    fn encode_qdelta1_chunk(frames: &[Vec<f64>], stride: usize, scale: f64) -> Vec<u8> {
        let n_frames = frames.len();
        let q: Vec<Vec<u32>> = frames
            .iter()
            .map(|f| f.iter().map(|&v| (v * scale).round() as i32 as u32).collect())
            .collect();
        let mut words = Vec::with_capacity(n_frames * stride);
        for t in 0..n_frames {
            for j in 0..stride {
                let d = if t == 0 {
                    q[0][j]
                } else {
                    q[t][j].wrapping_sub(q[t - 1][j])
                };
                words.push(zigzag(d));
            }
        }
        let shuffled = byte_shuffle4(&words);
        zstd::bulk::compress(&shuffled, 1).unwrap()
    }

    fn write_test_ftraj(
        dir: &Path,
        pos_codec: u32,
        frc_codec: u32,
        with_fmax: bool,
        n_chunks: usize,
        chunk_frames: usize,
        n_atoms: usize,
        scale: f64,
    ) {
        let stride = n_atoms * 3;
        let mut flags = FLAG_HAS_STEP;
        if frc_codec > 0 {
            flags |= FLAG_HAS_FORCES;
        }
        if with_fmax {
            flags |= FLAG_HAS_FMAX;
        }
        let mut hdr = vec![0u8; HEADER_SIZE + n_atoms];
        hdr[0..8].copy_from_slice(MAGIC);
        hdr[8..12].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
        hdr[12..16].copy_from_slice(&flags.to_le_bytes());
        hdr[16..20].copy_from_slice(&(n_atoms as u32).to_le_bytes());
        hdr[20..24].copy_from_slice(&(chunk_frames as u32).to_le_bytes());
        hdr[24..32].copy_from_slice(&scale.to_le_bytes());
        hdr[32..40].copy_from_slice(&scale.to_le_bytes());
        hdr[48..51].copy_from_slice(&[1, 1, 1]);
        for i in 0..n_atoms {
            hdr[HEADER_SIZE + i] = if i % 3 == 0 { 8 } else { 1 };
        }
        std::fs::write(dir.join("header.bin"), &hdr).unwrap();

        let mut pos_file = File::create(dir.join("pos.bin")).unwrap();
        let mut frc_file = (frc_codec > 0).then(|| File::create(dir.join("forces.bin")).unwrap());
        let mut cell_file = File::create(dir.join("cell.f32")).unwrap();
        let mut energy_file = File::create(dir.join("energy.f64")).unwrap();
        let mut fmax_file = with_fmax.then(|| File::create(dir.join("fmax.f32")).unwrap());
        let mut idx_bytes = Vec::with_capacity(n_chunks * CHUNK_ENTRY_SIZE);
        let mut pos_off = 0u64;
        let mut frc_off = 0u64;

        for c in 0..n_chunks {
            let start_frame = c * chunk_frames;
            let frames_f64: Vec<Vec<f64>> = (0..chunk_frames)
                .map(|t| {
                    let g = (start_frame + t) as f64;
                    (0..stride).map(|j| g * 0.01 + j as f64 * 0.001).collect()
                })
                .collect();
            let comp_pos = match pos_codec {
                3 => {
                    let f32s: Vec<Vec<f32>> = frames_f64
                        .iter()
                        .map(|r| r.iter().map(|&v| v as f32).collect())
                        .collect();
                    encode_fp32_xor_chunk(&f32s, stride)
                }
                4 => encode_fp64_xor_chunk(&frames_f64, stride),
                1 => encode_qdelta1_chunk(&frames_f64, stride, scale),
                _ => panic!("unsupported test codec"),
            };
            pos_file.write_all(&comp_pos).unwrap();

            let mut frc_comp_bytes = 0u32;
            let cur_frc_off = frc_off;
            if let Some(ref mut ff) = frc_file {
                let fframes: Vec<Vec<f32>> = (0..chunk_frames)
                    .map(|t| {
                        let g = (start_frame + t) as f32;
                        (0..stride).map(|j| g * 0.1 + (j % 3) as f32 * 0.25).collect()
                    })
                    .collect();
                let comp_frc = encode_fp32_xor_chunk(&fframes, stride);
                ff.write_all(&comp_frc).unwrap();
                frc_comp_bytes = comp_frc.len() as u32;
                frc_off += comp_frc.len() as u64;
            }

            let mut entry = [0u8; CHUNK_ENTRY_SIZE];
            let codec_flags = pos_codec | (frc_codec << 4);
            entry[8..16].copy_from_slice(&(start_frame as u64).to_le_bytes());
            entry[16..20].copy_from_slice(&(chunk_frames as u32).to_le_bytes());
            entry[20..24].copy_from_slice(&codec_flags.to_le_bytes());
            entry[24..32].copy_from_slice(&pos_off.to_le_bytes());
            entry[32..36].copy_from_slice(&(comp_pos.len() as u32).to_le_bytes());
            entry[40..48].copy_from_slice(&cur_frc_off.to_le_bytes());
            entry[48..52].copy_from_slice(&frc_comp_bytes.to_le_bytes());
            idx_bytes.extend_from_slice(&entry);
            pos_off += comp_pos.len() as u64;

            for t in 0..chunk_frames {
                let g = start_frame + t;
                let cell = [10.0f32 + g as f32 * 0.1, 0.0, 0.0, 0.0, 11.0, 0.0, 0.0, 0.0, 12.0];
                for v in cell {
                    cell_file.write_all(&v.to_le_bytes()).unwrap();
                }
                let e = -100.0 - g as f64 * 0.5;
                energy_file.write_all(&e.to_le_bytes()).unwrap();
                if let Some(ref mut mf) = fmax_file {
                    let fm = 1.25f32 + g as f32 * 0.05;
                    mf.write_all(&fm.to_le_bytes()).unwrap();
                }
            }
        }
        std::fs::write(dir.join("chunks.idx"), &idx_bytes).unwrap();
    }

    #[test]
    fn read_batch_f32_parallel_prefix_matches_read_frame_all_codecs() {
        for (pos_codec, frc_codec, with_fmax) in [
            (3u32, 0u32, false), // fp32 xor, no forces
            (3u32, 3u32, false), // fp32 xor + forces -> computed fmax
            (3u32, 3u32, true),  // fp32 xor + fmax.f32 column fast path
            (4u32, 0u32, false), // fp64 xor
            (1u32, 0u32, false), // quant delta1
        ] {
            let dir = tempfile::tempdir().unwrap();
            write_test_ftraj(dir.path(), pos_codec, frc_codec, with_fmax, 6, 4, 5, 1000.0);
            let reader = FlashTrajReader::open(dir.path(), 2, 16, 2).unwrap();

            // Sparse stride hits local_idx == 0 in every chunk (6 distinct chunks > cache 2).
            let sparse = [0, 4, 8, 12, 16, 20];
            let batch = reader.read_batch_f32(&sparse).unwrap();
            assert_eq!(batch.count, sparse.len());
            assert_eq!(batch.n_atoms, 5);

            for (slot, &idx) in sparse.iter().enumerate() {
                let frame = reader.read_frame(idx).unwrap();
                let exp_pos: Vec<f32> = frame.positions.iter().map(|&v| v as f32).collect();
                assert_eq!(
                    &batch.positions[slot * 15..(slot + 1) * 15],
                    exp_pos.as_slice(),
                    "pos mismatch codec={pos_codec} slot={slot}"
                );
                let exp_e = frame.energy.unwrap() as f32;
                assert_eq!(batch.energy[slot], exp_e);
                if with_fmax {
                    assert!((batch.fmax[slot] - (1.25f32 + idx as f32 * 0.05)).abs() < 1e-6);
                } else if frc_codec > 0 {
                    let exp_fm = frame.fmax(true).unwrap() as f32;
                    assert!((batch.fmax[slot] - exp_fm).abs() < 1e-5);
                } else {
                    assert!(batch.fmax[slot].is_nan());
                }
            }

            // Mixed non-zero local_idx across multiple chunks.
            let mixed = [1, 2, 6, 15, 23];
            let mbatch = reader.read_batch_f32(&mixed).unwrap();
            for (slot, &idx) in mixed.iter().enumerate() {
                let frame = reader.read_frame(idx).unwrap();
                let exp_pos: Vec<f32> = frame.positions.iter().map(|&v| v as f32).collect();
                assert_eq!(
                    &mbatch.positions[slot * 15..(slot + 1) * 15],
                    exp_pos.as_slice(),
                    "mixed pos mismatch codec={pos_codec} slot={slot}"
                );
            }
        }
    }

    #[test]
    fn preview_and_single_chunk_batch_skip_forces_when_fmax_sidecar_present() {
        let dir = tempfile::tempdir().unwrap();
        write_test_ftraj(dir.path(), 3, 3, true, 2, 4, 5, 1000.0);
        // Corrupt forces.bin to prove neither preview nor single-chunk read_batch_f32 decodes it
        // when fmax.f32 has finite values.
        let frc_len = std::fs::metadata(dir.path().join("forces.bin")).unwrap().len() as usize;
        std::fs::write(dir.path().join("forces.bin"), vec![0xffu8; frc_len]).unwrap();

        let reader = FlashTrajReader::open(dir.path(), 2, 16, 2).unwrap();
        assert_eq!(reader.n_atoms(), 5);

        let (preview_frame, preview_fmax) = reader.read_frame_for_preview(7).unwrap();
        assert_eq!(preview_frame.n_atoms(), 5);
        assert!(preview_frame.forces.is_none());
        assert!((preview_fmax.unwrap() - (1.25 + 7.0 * 0.05)).abs() < 1e-5);

        // Single-chunk batch hits missing.len() == 1 and populates LRU without touching forces.bin.
        let batch = reader.read_batch_f32(&[0, 1, 2]).unwrap();
        assert_eq!(batch.count, 3);
        assert!((batch.fmax[0] - 1.25).abs() < 1e-6);
        assert!((batch.fmax[2] - 1.35).abs() < 1e-6);
    }

    #[test]
    fn cached_pos_only_chunk_upgrades_with_forces_when_read_frame_or_nan_fmax_needs_it() {
        let dir = tempfile::tempdir().unwrap();
        write_test_ftraj(dir.path(), 3, 3, true, 2, 4, 5, 1000.0);
        // Overwrite frame 1 in fmax.f32 with NaN so single-chunk read must fall back to forces.bin.
        let mut fmax_bytes = std::fs::read(dir.path().join("fmax.f32")).unwrap();
        fmax_bytes[4..8].copy_from_slice(&f32::NAN.to_le_bytes());
        std::fs::write(dir.path().join("fmax.f32"), &fmax_bytes).unwrap();

        let reader = FlashTrajReader::open(dir.path(), 2, 16, 2).unwrap();
        // Warm chunk 0 with pos-only via frame 0 (finite sidecar fmax).
        let (p0, fm0) = reader.read_frame_for_preview(0).unwrap();
        assert!(p0.forces.is_none());
        assert!((fm0.unwrap() - 1.25).abs() < 1e-5);

        // Now frame 1 has NaN sidecar fmax: cached chunk 0 must lazily upgrade forces and compute fmax.
        let batch = reader.read_batch_f32(&[0, 1]).unwrap();
        assert!((batch.fmax[0] - 1.25).abs() < 1e-6);
        let full1 = reader.read_frame(1).unwrap();
        assert!(full1.forces.is_some());
        let expected_fm1 = full1.fmax(true).unwrap() as f32;
        assert!((batch.fmax[1] - expected_fm1).abs() < 1e-5);
    }
}
