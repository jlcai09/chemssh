use std::collections::BTreeMap;

use strucio_core::{FrameBatchF32, Result, StrucioError, symbol_for_number};
use strucio_wire::{
    ArraySliceMeta, CWB1_MAGIC, Cwb1Header, Cwb1Meta, PositionCodec, QDELTA16_ENCODING,
    QDELTA16_SCALE, encode_cwb1,
};

pub const QDELTA16_V2_ENCODING: &str = "qdelta16-split-v2";
pub const QDELTA16_ESCAPE_SENTINEL: i16 = i16::MIN;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QDeltaEncoded {
    V1 {
        q0: Vec<i32>,
        split: Vec<u8>,
    },
    V2 {
        q0: Vec<i32>,
        split: Vec<u8>,
        escapes: Vec<i32>,
    },
}

/// Encode `[count, n_atoms, 3]` row-major `f32` positions into `qdelta16-split-v1`
/// (when all frame-to-frame deltas fit in `[-32767, 32767]`) or `qdelta16-split-v2`
/// (encoding out-of-range deltas such as PBC wraps with the unused `-32768` sentinel
/// and an aligned `int32-le` escape table of exact quantized target coordinates).
///
/// Returns `None` (caller falls back to raw `f32`) when `count < 2`, `n_atoms == 0`,
/// any quantized coordinate is non-finite or overflows `i32`, or more than 25% of
/// deltas require escapes.
pub fn encode_qdelta16_adaptive(
    positions: &[f32],
    count: usize,
    n_atoms: usize,
) -> Option<QDeltaEncoded> {
    if count < 2 || n_atoms == 0 {
        return None;
    }
    let stride = n_atoms.checked_mul(3)?;
    let total = count.checked_mul(stride)?;
    if positions.len() != total {
        return None;
    }

    let quantize_frame = |slice: &[f32], out: &mut [i64]| -> bool {
        for (dst, &val) in out.iter_mut().zip(slice.iter()) {
            let q = (f64::from(val) * QDELTA16_SCALE).round_ties_even();
            if !q.is_finite() || q < f64::from(i32::MIN) || q > f64::from(i32::MAX) {
                return false;
            }
            *dst = q as i64;
        }
        true
    };

    let mut previous = vec![0i64; stride];
    if !quantize_frame(&positions[..stride], &mut previous) {
        return None;
    }
    let q0: Vec<i32> = previous.iter().map(|&v| v as i32).collect();
    let delta_frames = count - 1;
    let plane_len = delta_frames.checked_mul(stride)?;
    let split_len = plane_len.checked_mul(2)?;
    let max_escapes = plane_len / 4;
    let mut split = vec![0u8; split_len];
    let mut escapes: Vec<i32> = Vec::new();
    let mut current = vec![0i64; stride];
    let sentinel_le = QDELTA16_ESCAPE_SENTINEL.to_le_bytes();

    for slot in 0..delta_frames {
        let base = (slot + 1) * stride;
        if !quantize_frame(&positions[base..base + stride], &mut current) {
            return None;
        }
        let plane_off = slot * stride;
        for j in 0..stride {
            let delta = current[j] - previous[j];
            if (-32767..=32767).contains(&delta) {
                let le = (delta as i16).to_le_bytes();
                split[plane_off + j] = le[0];
                split[plane_len + plane_off + j] = le[1];
            } else {
                if escapes.len() >= max_escapes {
                    return None;
                }
                split[plane_off + j] = sentinel_le[0];
                split[plane_len + plane_off + j] = sentinel_le[1];
                escapes.push(current[j] as i32);
            }
        }
        std::mem::swap(&mut previous, &mut current);
    }

    if escapes.is_empty() {
        Some(QDeltaEncoded::V1 { q0, split })
    } else {
        Some(QDeltaEncoded::V2 { q0, split, escapes })
    }
}

/// Encode a fixed-topology `FrameBatchF32` into a `CWB1` payload.
///
/// - `PositionCodec::Raw` delegates directly to `strucio_wire::encode_cwb1`.
/// - `PositionCodec::QDelta16` emits `qdelta16-split-v1` (byte-for-byte identical
///   to `strucio_wire::encode_cwb1`) when no deltas exceed `[-32767, 32767]`,
///   `qdelta16-split-v2` with an escape table when sparse large jumps (e.g. PBC
///   wrapping or `stride > 1`) occur, and falls back to uncompressed `raw` if
///   quantization fails or escapes exceed 25% of deltas.
pub fn encode_cwb1_adaptive(
    batch: &FrameBatchF32,
    meta: &Cwb1Meta<'_>,
    codec: PositionCodec,
) -> Result<Vec<u8>> {
    if !matches!(codec, PositionCodec::QDelta16) {
        return encode_cwb1(batch, meta, PositionCodec::Raw);
    }

    validate_batch(batch, meta.frame_indices)?;

    let Some(qdelta) = encode_qdelta16_adaptive(&batch.positions, batch.count, batch.n_atoms) else {
        return encode_cwb1(batch, meta, PositionCodec::Raw);
    };

    let mut symbols = Vec::with_capacity(batch.n_atoms);
    for &z in &batch.numbers {
        if !(0..=118).contains(&z) {
            return Err(StrucioError::InvalidData(format!(
                "invalid atomic number {z} for CWB1 encoding"
            )));
        }
        symbols.push(symbol_for_number(z).to_string());
    }

    let mut arrays = BTreeMap::new();
    let mut cursor = 0usize;

    let (encoding_name, pos_pad1, pos_pad2, esc_pad) = match &qdelta {
        QDeltaEncoded::V1 { q0, split } => {
            let p1 = plan_array(
                &mut cursor,
                &mut arrays,
                "positions_q0",
                q0.len().saturating_mul(4),
                vec![batch.n_atoms, 3],
                4,
            );
            let p2 = plan_array(
                &mut cursor,
                &mut arrays,
                "positions_qdelta_split",
                split.len(),
                vec![2, batch.count - 1, batch.n_atoms, 3],
                1,
            );
            (QDELTA16_ENCODING, p1, p2, None)
        }
        QDeltaEncoded::V2 { q0, split, escapes } => {
            let p1 = plan_array(
                &mut cursor,
                &mut arrays,
                "positions_q0",
                q0.len().saturating_mul(4),
                vec![batch.n_atoms, 3],
                4,
            );
            let p2 = plan_array(
                &mut cursor,
                &mut arrays,
                "positions_qdelta_split",
                split.len(),
                vec![2, batch.count - 1, batch.n_atoms, 3],
                1,
            );
            let p3 = plan_array(
                &mut cursor,
                &mut arrays,
                "positions_qdelta_escapes",
                escapes.len().saturating_mul(4),
                vec![escapes.len()],
                4,
            );
            (QDELTA16_V2_ENCODING, p1, p2, Some(p3))
        }
    };

    let fi_pad = meta.frame_indices.map(|fi| {
        plan_array(
            &mut cursor,
            &mut arrays,
            "frame_indices",
            fi.len().saturating_mul(4),
            vec![batch.count],
            4,
        )
    });

    let cells_pad = plan_array(
        &mut cursor,
        &mut arrays,
        "cells",
        batch.cells.len().saturating_mul(4),
        vec![batch.count, 3, 3],
        4,
    );

    let tags_pad = batch.tags.as_ref().map(|tags| {
        plan_array(
            &mut cursor,
            &mut arrays,
            "tags",
            tags.len().saturating_mul(4),
            vec![batch.count, batch.n_atoms],
            4,
        )
    });

    let energy_pad = plan_array(
        &mut cursor,
        &mut arrays,
        "energy",
        batch.energy.len().saturating_mul(4),
        vec![batch.count],
        4,
    );

    let fmax_pad = plan_array(
        &mut cursor,
        &mut arrays,
        "fmax",
        batch.fmax.len().saturating_mul(4),
        vec![batch.count],
        4,
    );

    let fm_pad = batch.fixed_mask.as_ref().map(|fm| {
        plan_array(
            &mut cursor,
            &mut arrays,
            "fixed_mask",
            fm.len(),
            vec![batch.count, batch.n_atoms],
            1,
        )
    });

    let header = Cwb1Header {
        version: 1,
        dtype: "float32-le".to_string(),
        int_dtype: "int32-le".to_string(),
        start: meta.start,
        count: batch.count,
        n_frames_total: meta.n_frames_total,
        n_atoms: batch.n_atoms,
        topology_stable: true,
        path: meta.path.to_string(),
        name: meta.name.to_string(),
        format: meta.format.to_string(),
        symbols,
        numbers: batch.numbers.clone(),
        pbc: batch.pbc,
        arrays,
        nan_means_null: vec!["energy".to_string(), "fmax".to_string()],
        frame_encoding: None,
        positions_encoding: Some(encoding_name.to_string()),
        positions_scale: Some(QDELTA16_SCALE),
    };

    let header_bytes = serde_json::to_vec(&header)
        .map_err(|e| StrucioError::InvalidData(format!("failed to serialize CWB1 header: {e}")))?;
    let header_len_u32 = u32::try_from(header_bytes.len()).map_err(|_| {
        StrucioError::InvalidData("CWB1 JSON header exceeds u32 length".to_string())
    })?;
    let header_pad = (4 - (header_bytes.len() % 4)) % 4;

    let mut out = Vec::with_capacity(8 + header_bytes.len() + header_pad + cursor);
    out.extend_from_slice(CWB1_MAGIC);
    out.extend_from_slice(&header_len_u32.to_le_bytes());
    out.extend_from_slice(&header_bytes);
    out.resize(out.len() + header_pad, 0);

    match qdelta {
        QDeltaEncoded::V1 { q0, split } => {
            if pos_pad1 > 0 {
                out.resize(out.len() + pos_pad1, 0);
            }
            push_i32_le(&mut out, &q0);
            if pos_pad2 > 0 {
                out.resize(out.len() + pos_pad2, 0);
            }
            out.extend_from_slice(&split);
        }
        QDeltaEncoded::V2 { q0, split, escapes } => {
            if pos_pad1 > 0 {
                out.resize(out.len() + pos_pad1, 0);
            }
            push_i32_le(&mut out, &q0);
            if pos_pad2 > 0 {
                out.resize(out.len() + pos_pad2, 0);
            }
            out.extend_from_slice(&split);
            if let Some(pad) = esc_pad
                && pad > 0
            {
                out.resize(out.len() + pad, 0);
            }
            push_i32_le(&mut out, &escapes);
        }
    }

    if let (Some(fi), Some(pad)) = (meta.frame_indices, fi_pad) {
        if pad > 0 {
            out.resize(out.len() + pad, 0);
        }
        push_i32_le(&mut out, fi);
    }

    if cells_pad > 0 {
        out.resize(out.len() + cells_pad, 0);
    }
    push_f32_le(&mut out, &batch.cells);

    if let (Some(tags), Some(pad)) = (batch.tags.as_ref(), tags_pad) {
        if pad > 0 {
            out.resize(out.len() + pad, 0);
        }
        push_i32_le(&mut out, tags);
    }

    if energy_pad > 0 {
        out.resize(out.len() + energy_pad, 0);
    }
    push_f32_le(&mut out, &batch.energy);

    if fmax_pad > 0 {
        out.resize(out.len() + fmax_pad, 0);
    }
    push_f32_le(&mut out, &batch.fmax);

    if let (Some(fm), Some(pad)) = (batch.fixed_mask.as_ref(), fm_pad) {
        if pad > 0 {
            out.resize(out.len() + pad, 0);
        }
        out.extend_from_slice(fm);
    }

    Ok(out)
}

fn validate_batch(batch: &FrameBatchF32, frame_indices: Option<&[i32]>) -> Result<()> {
    if batch.count == 0 {
        return Err(StrucioError::InvalidData(
            "CWB1 batch must contain at least one frame".to_string(),
        ));
    }
    if batch.numbers.len() != batch.n_atoms {
        return Err(StrucioError::InvalidData(format!(
            "numbers length mismatch: expected {}, got {}",
            batch.n_atoms,
            batch.numbers.len()
        )));
    }
    let expected_pos = batch
        .count
        .checked_mul(batch.n_atoms)
        .and_then(|v| v.checked_mul(3))
        .ok_or_else(|| StrucioError::InvalidData("positions length overflow".to_string()))?;
    if batch.positions.len() != expected_pos {
        return Err(StrucioError::InvalidData(format!(
            "positions length mismatch: expected {expected_pos}, got {}",
            batch.positions.len()
        )));
    }
    let expected_cells = batch
        .count
        .checked_mul(9)
        .ok_or_else(|| StrucioError::InvalidData("cells length overflow".to_string()))?;
    if batch.cells.len() != expected_cells {
        return Err(StrucioError::InvalidData(format!(
            "cells length mismatch: expected {expected_cells}, got {}",
            batch.cells.len()
        )));
    }
    if batch.energy.len() != batch.count {
        return Err(StrucioError::InvalidData(format!(
            "energy length mismatch: expected {}, got {}",
            batch.count,
            batch.energy.len()
        )));
    }
    if batch.fmax.len() != batch.count {
        return Err(StrucioError::InvalidData(format!(
            "fmax length mismatch: expected {}, got {}",
            batch.count,
            batch.fmax.len()
        )));
    }
    let expected_atom_frames = batch
        .count
        .checked_mul(batch.n_atoms)
        .ok_or_else(|| StrucioError::InvalidData("atom-frame count overflow".to_string()))?;
    if let Some(tags) = batch.tags.as_ref()
        && tags.len() != expected_atom_frames
    {
        return Err(StrucioError::InvalidData(format!(
            "tags length mismatch: expected {expected_atom_frames}, got {}",
            tags.len()
        )));
    }
    if let Some(fm) = batch.fixed_mask.as_ref()
        && fm.len() != expected_atom_frames
    {
        return Err(StrucioError::InvalidData(format!(
            "fixed_mask length mismatch: expected {expected_atom_frames}, got {}",
            fm.len()
        )));
    }
    if let Some(fi) = frame_indices
        && fi.len() != batch.count
    {
        return Err(StrucioError::InvalidData(format!(
            "frame_indices length mismatch: expected {}, got {}",
            batch.count,
            fi.len()
        )));
    }
    Ok(())
}

fn plan_array(
    cursor: &mut usize,
    arrays: &mut BTreeMap<String, ArraySliceMeta>,
    name: &str,
    byte_length: usize,
    shape: Vec<usize>,
    align: usize,
) -> usize {
    let pad = if align > 1 {
        (align - (*cursor % align)) % align
    } else {
        0
    };
    *cursor += pad;
    let offset = *cursor;
    *cursor += byte_length;
    arrays.insert(
        name.to_string(),
        ArraySliceMeta {
            offset,
            byte_length,
            shape,
        },
    );
    pad
}

fn push_i32_le(out: &mut Vec<u8>, values: &[i32]) {
    for &v in values {
        out.extend_from_slice(&v.to_le_bytes());
    }
}

fn push_f32_le(out: &mut Vec<u8>, values: &[f32]) {
    for &v in values {
        out.extend_from_slice(&v.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_batch(n_atoms: usize, count: usize, positions: Vec<f32>) -> FrameBatchF32 {
        FrameBatchF32 {
            count,
            n_atoms,
            numbers: vec![8; n_atoms],
            pbc: [true, true, true],
            positions,
            cells: vec![52.73, 0.0, 0.0, 0.0, 42.18, 0.0, 0.0, 0.0, 60.0].repeat(count),
            energy: vec![-100.0; count],
            fmax: vec![0.05; count],
            tags: None,
            fixed_mask: None,
        }
    }

    fn test_meta<'a>(count: usize, frame_indices: Option<&'a [i32]>) -> Cwb1Meta<'a> {
        Cwb1Meta {
            start: 0,
            n_frames_total: count,
            path: "/tmp/test.ftraj",
            name: "test.ftraj",
            format: "flashtraj",
            frame_indices,
        }
    }

    fn decode_cwb1_positions_any(payload: &[u8]) -> (Cwb1Header, Vec<f32>) {
        assert_eq!(&payload[..4], CWB1_MAGIC);
        let hlen = u32::from_le_bytes(payload[4..8].try_into().unwrap()) as usize;
        let header: Cwb1Header = serde_json::from_slice(&payload[8..8 + hlen]).unwrap();
        let pad = (4 - (hlen % 4)) % 4;
        let body = &payload[8 + hlen + pad..];

        let read_i32 = |name: &str| -> Vec<i32> {
            let spec = &header.arrays[name];
            assert_eq!(spec.offset % 4, 0);
            assert_eq!(spec.byte_length % 4, 0);
            body[spec.offset..spec.offset + spec.byte_length]
                .chunks_exact(4)
                .map(|c| i32::from_le_bytes(c.try_into().unwrap()))
                .collect()
        };

        match header.positions_encoding.as_deref() {
            None => {
                let spec = &header.arrays["positions"];
                let pos = body[spec.offset..spec.offset + spec.byte_length]
                    .chunks_exact(4)
                    .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
                    .collect();
                (header, pos)
            }
            Some(enc @ ("qdelta16-split-v1" | "qdelta16-split-v2")) => {
                let frame_len = header.n_atoms * 3;
                let plane_len = (header.count - 1) * frame_len;
                let scale = header.positions_scale.unwrap_or(QDELTA16_SCALE);
                let q0 = read_i32("positions_q0");
                let split_spec = &header.arrays["positions_qdelta_split"];
                let split = &body[split_spec.offset..split_spec.offset + split_spec.byte_length];
                assert_eq!(split.len(), 2 * plane_len);
                let escapes = if enc == QDELTA16_V2_ENCODING {
                    Some(read_i32("positions_qdelta_escapes"))
                } else {
                    None
                };

                let mut acc = q0;
                let mut positions = Vec::with_capacity(header.count * frame_len);
                for &q in &acc {
                    positions.push((f64::from(q) / scale) as f32);
                }
                let mut esc_idx = 0usize;
                for f in 1..header.count {
                    for j in 0..frame_len {
                        let k = (f - 1) * frame_len + j;
                        let d = i16::from_le_bytes([split[k], split[plane_len + k]]);
                        if enc == QDELTA16_V2_ENCODING && d == QDELTA16_ESCAPE_SENTINEL {
                            acc[j] = escapes.as_ref().unwrap()[esc_idx];
                            esc_idx += 1;
                        } else {
                            acc[j] = acc[j].checked_add(i32::from(d)).unwrap();
                        }
                        positions.push((f64::from(acc[j]) / scale) as f32);
                    }
                }
                if let Some(esc) = escapes {
                    assert_eq!(esc_idx, esc.len());
                }
                (header, positions)
            }
            other => panic!("unexpected positions_encoding: {other:?}"),
        }
    }

    #[test]
    fn v1_output_is_byte_identical_to_strucio_wire() {
        let positions = vec![
            1.0, 2.0, 3.0, 4.0, 5.0, 6.0, // frame 0
            1.05, 1.98, 3.12, 4.01, 4.95, 6.03, // frame 1
            1.10, 1.95, 3.25, 4.02, 4.91, 6.09, // frame 2
        ];
        let batch = make_batch(2, 3, positions);
        let fi = [0, 2, 4];
        let meta = test_meta(3, Some(&fi));

        let adaptive = encode_cwb1_adaptive(&batch, &meta, PositionCodec::QDelta16).unwrap();
        let baseline = encode_cwb1(&batch, &meta, PositionCodec::QDelta16).unwrap();
        assert_eq!(adaptive, baseline);
    }

    #[test]
    fn pbc_wrap_uses_v2_escape_table_and_roundtrips_accurately() {
        // 3 atoms x 3 frames => plane_len = 18, max_escapes = 4.
        // Atom 0 wraps across a 52.73 A box in frame 1 and wraps back in frame 2;
        // remaining coordinates move normally.
        let positions = vec![
            // frame 0
            52.500, 10.000, 20.000, 1.000, 2.000, 3.000, 15.000, 16.000, 17.000,
            // frame 1 (atom 0 x wraps -52.400 A -> 0.100 A)
            0.100, 10.050, 19.980, 1.020, 2.010, 2.990, 15.010, 15.990, 17.020,
            // frame 2 (atom 0 x moves normally +0.040 A, atom 2 z wraps +59.800 A)
            0.140, 10.080, 19.950, 1.030, 2.015, 2.985, 15.020, 15.980, 76.820,
        ];
        let batch = make_batch(3, 3, positions.clone());
        let meta = test_meta(3, None);

        let payload = encode_cwb1_adaptive(&batch, &meta, PositionCodec::QDelta16).unwrap();
        let (header, decoded) = decode_cwb1_positions_any(&payload);

        assert_eq!(
            header.positions_encoding.as_deref(),
            Some(QDELTA16_V2_ENCODING)
        );
        assert_eq!(header.arrays["positions_qdelta_escapes"].shape, vec![2]);
        assert_eq!(header.arrays["positions_qdelta_escapes"].offset % 4, 0);
        assert_eq!(decoded.len(), positions.len());
        for (a, b) in decoded.iter().zip(positions.iter()) {
            assert!(
                (a - b).abs() <= 0.0011,
                "mismatch: decoded={a} expected={b}"
            );
        }
    }

    #[test]
    fn high_escape_rate_falls_back_to_raw_float32() {
        // Every coordinate jumps by > 50 A (100% escapes > 25% cap).
        let positions = vec![
            0.0, 0.0, 0.0, 1.0, 1.0, 1.0, // frame 0
            50.0, 50.0, 50.0, 60.0, 60.0, 60.0, // frame 1
            0.0, 0.0, 0.0, 1.0, 1.0, 1.0, // frame 2
        ];
        let batch = make_batch(2, 3, positions.clone());
        let meta = test_meta(3, None);

        let payload = encode_cwb1_adaptive(&batch, &meta, PositionCodec::QDelta16).unwrap();
        let (header, decoded) = decode_cwb1_positions_any(&payload);

        assert_eq!(header.positions_encoding, None);
        assert!(header.arrays.contains_key("positions"));
        assert!(!header.arrays.contains_key("positions_qdelta_escapes"));
        assert_eq!(decoded, positions);
    }

    #[test]
    fn odd_split_length_still_four_byte_aligns_escapes() {
        // 1 atom x 4 frames => plane_len = 9, split = 18 bytes (2 mod 4).
        // 1 escape (<= 9/4 = 2) requires 2 bytes of padding before int32-le escapes.
        let positions = vec![
            0.0, 0.0, 0.0, // frame 0
            50.0, 0.1, 0.2, // frame 1 (1 escape on x)
            50.1, 0.2, 0.3, // frame 2
            50.2, 0.3, 0.4, // frame 3
        ];
        let batch = make_batch(1, 4, positions.clone());
        let meta = test_meta(4, None);

        let payload = encode_cwb1_adaptive(&batch, &meta, PositionCodec::QDelta16).unwrap();
        let (header, decoded) = decode_cwb1_positions_any(&payload);

        assert_eq!(
            header.positions_encoding.as_deref(),
            Some(QDELTA16_V2_ENCODING)
        );
        assert_eq!(header.arrays["positions_qdelta_split"].byte_length, 18);
        assert_eq!(header.arrays["positions_qdelta_escapes"].offset % 4, 0);
        for (a, b) in decoded.iter().zip(positions.iter()) {
            assert!((a - b).abs() <= 0.0011);
        }
    }
}
