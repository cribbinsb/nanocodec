//! Forward AV2 prediction: one previous picture, GLOBALMV or quarter-pel NEWMV.
//!
//! Reuses the intra path's transform reconstruction and coefficient contexts.
//! Every block is predicted from the previous reconstructed picture; a block
//! whose quantized residuals vanish carries skip syntax and no coefficients.
use crate::{
    coeff, entropy,
    intra::{self, Tile},
    motion, mv_refs, partition,
    search::{Search, SearchParams},
    transform,
};
use nc_common::decode::{DecodeError, Result};
use nc_common::{Picture, PlaneIndex};
use nc_dsp::Dsp;

const IS_INTER: [u16; 2] = [31246, 0];
const SKIP: [[u16; 2]; 3] = [[6903, 0], [18452, 0], [28170, 0]];

// AV2 keeps two spatial samples even when both point to the same neighbour:
// bottom-left, above-right, left, above (first two available entries).
fn skip_context(above: &[bool], left: &[bool], x: usize, y: usize) -> usize {
    match (x > 0, y > 0) {
        (false, false) => 0,
        (true, false) => 2 * usize::from(left[y / 8]),
        (false, true) => 2 * usize::from(above[x / 8]),
        (true, true) => usize::from(left[y / 8]) + usize::from(above[x / 8]),
    }
}

fn check_reference(source: &Picture, reference: &Picture) -> Result<()> {
    if source.width() != reference.width() || source.height() != reference.height() {
        return Err(DecodeError::Unsupported("AV2 reference dimension mismatch"));
    }
    Ok(())
}
fn prediction(
    dsp: &Dsp,
    reference: &Picture,
    plane: usize,
    x: usize,
    y: usize,
    vector: (i32, i32),
) -> Result<[i32; 16]> {
    let mut pixels = [0; 16];
    crate::prediction::predict(
        dsp,
        reference.plane(PlaneIndex::ALL[plane]),
        x,
        y,
        vector,
        u8::from(plane != 0),
        &mut pixels,
    )?;
    Ok(pixels.map(i32::from))
}

/// Write a single-reference zero-motion tile, returning its reconstruction.
/// The enclosing inter header must select one reference and independent CDFs.
/// # Errors
/// Rejects unsupported dimensions, reference geometry or arithmetic syntax.
pub fn encode_tile(
    source: &Picture,
    reference: &Picture,
    qindex: u8,
) -> Result<(Vec<u8>, Picture)> {
    encode_tile_impl(source, reference, qindex, None, false)
}

struct Prepared {
    vector: (i32, i32),
    coefficients: [[i32; 16]; 6],
    pixels: [[u8; 16]; 6],
    distortion: [u64; 2],
    skip: bool,
}
impl Prepared {
    fn new(
        source: &Picture,
        reference: &Picture,
        qindex: u8,
        position: (usize, usize),
        vector: (i32, i32),
        dsp: &Dsp,
        measure_distortion: bool,
    ) -> Result<Self> {
        let mut result = Self {
            vector,
            coefficients: [[0; 16]; 6],
            pixels: [[0; 16]; 6],
            distortion: [0; 2],
            skip: true,
        };
        for (index, (plane, x, y)) in intra::blocks(position.0, position.1)
            .into_iter()
            .enumerate()
        {
            let predicted = prediction(dsp, reference, plane, x, y, vector)?;
            let view = source.plane(PlaneIndex::ALL[plane]).view();
            let residual =
                std::array::from_fn(|i| i32::from(view.row(y + i / 4)[x + i % 4]) - predicted[i]);
            let coefficients = if residual.iter().all(|&v| v == 0) {
                [0; 16]
            } else {
                transform::quantize(&residual, qindex)?
            };
            let zero = coefficients.iter().all(|&v| v == 0);
            let inverse = if zero {
                [0; 16]
            } else {
                transform::reconstruct(&coefficients, qindex)?
            };
            result.skip &= zero;
            for i in 0..16 {
                let value = (predicted[i] + inverse[i]).clamp(0, 255) as u8;
                result.pixels[index][i] = value;
            }
            if measure_distortion {
                for i in 0..16 {
                    let error = i64::from(view.row(y + i / 4)[x + i % 4])
                        - i64::from(result.pixels[index][i]);
                    result.distortion[usize::from(plane != 0)] += (error * error) as u64;
                }
            }
            result.coefficients[index] = coefficients;
        }
        Ok(result)
    }
    fn cost(&self, bits: f64, qindex: u8, params: SearchParams) -> f64 {
        if qindex == 0 {
            return bits;
        }
        let pixel_step = f64::from(transform::quantizer_step_q3(qindex)) / 64.0;
        self.distortion[0] as f64
            + f64::from(params.chroma_weight) * self.distortion[1] as f64
            + f64::from(params.rd_lambda_scale) * pixel_step * pixel_step * bits
    }
    fn store_pixels(&self, tile: &mut Tile, x: usize, y: usize) {
        for (index, (plane, bx, by)) in intra::blocks(x, y).into_iter().enumerate() {
            let mut view = tile
                .reconstruction
                .plane_mut(PlaneIndex::ALL[plane])
                .view_mut();
            for row in 0..4 {
                view.row_mut(by + row)[bx..bx + 4]
                    .copy_from_slice(&self.pixels[index][row * 4..row * 4 + 4]);
            }
        }
    }
}

fn write_block(
    writer: &mut entropy::Writer,
    tile: &mut Tile,
    prepared: &Prepared,
    candidates: mv_refs::Candidates,
    position: (usize, usize),
    qindex: u8,
    skip_context: usize,
) -> Result<()> {
    let is_new = prepared.vector != (0, 0);
    writer.model(1, &IS_INTER, |m| &mut m.is_inter[0])?;
    writer.model(usize::from(prepared.skip), &SKIP[skip_context], |m| {
        &mut m.block_skip[skip_context]
    })?;
    mv_refs::write_mode(writer, candidates.mode_context, is_new)?;
    if is_new {
        mv_refs::write_drl(writer, candidates, 0)?;
        motion::write_mv(
            writer,
            prepared.vector.0 - candidates.vectors[0].0,
            prepared.vector.1 - candidates.vectors[0].1,
        )?;
    }
    if !prepared.skip {
        if qindex == 0 {
            writer.model(0, &[16384, 0], |m| &mut m.lossless_size[1][1])?;
        } else {
            partition::write_inter_tx4_partition(writer)?;
        }
    }
    let mut u_nonzero = false;
    for (index, (plane, x, y)) in intra::blocks(position.0, position.1)
        .into_iter()
        .enumerate()
    {
        let coefficients = &prepared.coefficients[index];
        if !prepared.skip {
            let mut context = tile.context(plane, x, y, u_nonzero);
            context.is_inter = true;
            coeff::write(writer, coefficients, qindex, context)?;
        }
        if plane == 1 {
            u_nonzero = coefficients.iter().any(|&c| c != 0);
        }
        tile.update_context(plane, x, y, coefficients);
    }
    Ok(())
}

fn encode_tile_impl(
    source: &Picture,
    reference: &Picture,
    qindex: u8,
    params: Option<SearchParams>,
    adaptive_cdf: bool,
) -> Result<(Vec<u8>, Picture)> {
    check_reference(source, reference)?;
    let (width, height) = (source.width(), source.height());
    let mut tile = Tile::new(width, height, qindex)?;
    let dsp = Dsp::new();
    let mut writer = entropy::Writer::new();
    if adaptive_cdf {
        writer.enable_adaptation(qindex);
    }
    let mut references = mv_refs::ReferenceGrid::new(width, height)?;
    let search = params.map(|params| {
        let mut search = Search::new(qindex);
        search.set_params(params);
        search
    });
    let mut above = vec![false; width / 8];
    let mut left = vec![false; height / 8];
    partition::write_8x8(&mut writer, width, height, |writer, x, y| {
        let candidates = references.candidates(x, y)?;
        let skip_context = skip_context(&above, &left, x, y);
        let mut best = Prepared::new(
            source,
            reference,
            qindex,
            (x, y),
            (0, 0),
            &dsp,
            params.is_some() && qindex != 0,
        )?;
        if let (Some(search), Some(params)) = (&search, params) {
            let finalists = search.find(source, reference, x, y, candidates.vectors);
            if finalists != [(0, 0); 2] {
                let entropy_state = writer.checkpoint();
                let contexts = tile.save_contexts(x, y);
                let before = writer.bits();
                write_block(
                    writer,
                    &mut tile,
                    &best,
                    candidates,
                    (x, y),
                    qindex,
                    skip_context,
                )?;
                let mut best_cost = best.cost(writer.bits() - before, qindex, params);
                writer.restore(&entropy_state);
                tile.restore_contexts(x, y, contexts);
                for (index, vector) in finalists.into_iter().enumerate() {
                    if vector == (0, 0) || (index == 1 && vector == finalists[0]) {
                        continue;
                    }
                    let candidate = Prepared::new(
                        source,
                        reference,
                        qindex,
                        (x, y),
                        vector,
                        &dsp,
                        qindex != 0,
                    )?;
                    write_block(
                        writer,
                        &mut tile,
                        &candidate,
                        candidates,
                        (x, y),
                        qindex,
                        skip_context,
                    )?;
                    let cost = candidate.cost(writer.bits() - before, qindex, params);
                    writer.restore(&entropy_state);
                    tile.restore_contexts(x, y, contexts);
                    if cost < best_cost {
                        best_cost = cost;
                        best = candidate;
                    }
                }
            }
        }
        write_block(
            writer,
            &mut tile,
            &best,
            candidates,
            (x, y),
            qindex,
            skip_context,
        )?;
        best.store_pixels(&mut tile, x, y);
        references.commit(x, y, best.vector, best.vector != (0, 0))?;
        above[x / 8] = best.skip;
        left[y / 8] = best.skip;
        Ok(())
    })?;
    Ok((writer.finish(), tile.reconstruction))
}

/// Read a single-reference GLOBALMV/NEWMV tile against its previous picture.
/// # Errors
/// Rejects unsupported modes, malformed coefficients and invalid dimensions.
pub fn decode_tile(data: &[u8], reference: &Picture, qindex: u8) -> Result<Picture> {
    decode_tile_with_adaptation(data, reference, qindex, false)
}
pub(crate) fn decode_tile_with_adaptation(
    data: &[u8],
    reference: &Picture,
    qindex: u8,
    adaptive_cdf: bool,
) -> Result<Picture> {
    let (width, height) = (reference.width(), reference.height());
    let mut tile = Tile::new(width, height, qindex)?;
    let dsp = Dsp::new();
    let mut reader = entropy::Reader::new(data)?;
    if adaptive_cdf {
        reader.enable_adaptation(qindex);
    }
    let mut references = mv_refs::ReferenceGrid::new(width, height)?;
    let mut above = vec![false; width / 8];
    let mut left = vec![false; height / 8];
    partition::read_8x8(&mut reader, width, height, |reader, x, y| {
        let candidates = references.candidates(x, y)?;
        let skip_context = skip_context(&above, &left, x, y);
        if reader.model(&IS_INTER, |m| &mut m.is_inter[0])? != 1 {
            return Err(DecodeError::Unsupported(
                "AV2 intra block inside forward tile",
            ));
        }
        let skip = reader.model(&SKIP[skip_context], |m| &mut m.block_skip[skip_context])? != 0;
        let is_new = mv_refs::read_mode(reader, candidates.mode_context)?;
        let vector = if is_new {
            let index = mv_refs::read_drl(reader, candidates)?;
            let delta = motion::read_mv(reader)?;
            (
                candidates.vectors[index].0 + delta.0,
                candidates.vectors[index].1 + delta.1,
            )
        } else {
            (0, 0)
        };
        if !skip {
            if qindex == 0 {
                if reader.model(&[16384, 0], |m| &mut m.lossless_size[1][1])? != 0 {
                    return Err(DecodeError::Unsupported(
                        "AV2 large lossless inter transform",
                    ));
                }
            } else {
                partition::read_inter_tx4_partition(reader)?;
            }
        }
        let mut u_nonzero = false;
        for (plane, bx, by) in intra::blocks(x, y) {
            let mut context = tile.context(plane, bx, by, u_nonzero);
            context.is_inter = true;
            let coefficients = if skip {
                [0; 16]
            } else {
                coeff::read(reader, qindex, context)?
            };
            if plane == 1 {
                u_nonzero = coefficients.iter().any(|&c| c != 0);
            }
            tile.reconstruct(
                plane,
                bx,
                by,
                &prediction(&dsp, reference, plane, bx, by, vector)?,
                &coefficients,
            )?;
        }
        references.commit(x, y, vector, is_new)?;
        above[x / 8] = skip;
        left[y / 8] = skip;
        Ok(())
    })?;
    Ok(tile.reconstruction)
}

/// Encode one forward packet, refreshing every slot to keep one distinct reference.
/// # Errors
/// Rejects incompatible source/reference geometry or unsupported frame syntax.
pub fn encode_inter(
    source: &Picture,
    reference: &Picture,
    qindex: u8,
    order_hint: u16,
) -> Result<intra::EncodedFrame> {
    encode_inter_impl(source, reference, qindex, order_hint, None, false)
}

/// Encode a forward packet using bounded quarter-pel search and finalist rate–distortion selection.
/// # Errors
/// Rejects incompatible pictures or unsupported syntax constraints.
pub fn encode_inter_motion(
    source: &Picture,
    reference: &Picture,
    qindex: u8,
    order_hint: u16,
) -> Result<intra::EncodedFrame> {
    encode_inter_with_params(
        source,
        reference,
        qindex,
        order_hint,
        SearchParams {
            cdf_adaptation: 0.0,
            ..Default::default()
        },
    )
}
pub(crate) fn encode_inter_with_params(
    source: &Picture,
    reference: &Picture,
    qindex: u8,
    order_hint: u16,
    params: SearchParams,
) -> Result<intra::EncodedFrame> {
    encode_inter_with_options(source, reference, qindex, order_hint, true, params)
}
pub(crate) fn encode_inter_with_options(
    source: &Picture,
    reference: &Picture,
    qindex: u8,
    order_hint: u16,
    motion: bool,
    params: SearchParams,
) -> Result<intra::EncodedFrame> {
    encode_inter_impl(
        source,
        reference,
        qindex,
        order_hint,
        motion.then_some(params),
        params.cdf_adaptation >= 0.5,
    )
}
fn encode_inter_impl(
    source: &Picture,
    reference: &Picture,
    qindex: u8,
    order_hint: u16,
    params: Option<SearchParams>,
    adaptive_cdf: bool,
) -> Result<intra::EncodedFrame> {
    let (tile, reconstruction) = encode_tile_impl(source, reference, qindex, params, adaptive_cdf)?;

    let sequence = crate::sequence::SequenceHeader {
        id: 0,
        max_width: source.width() as u32,
        max_height: source.height() as u32,
        level: 31,
        single_picture: false,
        order_hint_bits: 8,
    };
    let header = crate::frame_header::InterHeader {
        order_hint,
        quantizer: qindex,
        transform_select: qindex != 0,
        refresh_flags: 255,
        adaptive_cdf,
    };
    let mut payload = crate::frame_header::write_inter(&sequence, header)?;
    payload.extend(tile);
    let mut packet = Vec::new();
    crate::obu::write(
        crate::obu::Header {
            obu_type: 2,
            temporal_id: 0,
            embedded_id: 0,
            extended_id: crate::obu::GLOBAL_XLAYER_ID,
        },
        &[],
        &mut packet,
    )?;
    crate::obu::write(
        crate::obu::Header {
            obu_type: 7,
            temporal_id: 0,
            embedded_id: 0,
            extended_id: 0,
        },
        &payload,
        &mut packet,
    )?;
    Ok(intra::EncodedFrame {
        packet,
        reconstruction,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lossless_finalists_reduce_texture_bytes_and_preserve_pixels() {
        let mut reference = Picture::new(64, 64, 0).unwrap();
        let mut source = reference.clone();
        for p in PlaneIndex::ALL {
            let mut reference = reference.plane_mut(p).view_mut();
            let mut source = source.plane_mut(p).view_mut();
            for y in 0..reference.height() {
                for x in 0..reference.width() {
                    let i = y * reference.width() + x;
                    reference.row_mut(y)[x] = ((i * 37 + i / 64 * 11 + 19) % 256) as u8;
                    source.row_mut(y)[x] =
                        ((i * 37 + i / 64 * 11 + 19 + 23 * ((i / 8) % 2)) % 256) as u8;
                }
            }
        }
        let (baseline, _) = encode_tile_impl(&source, &reference, 0, None, false).unwrap();
        let (selected, reconstruction) =
            encode_tile_impl(&source, &reference, 0, Some(SearchParams::default()), false).unwrap();
        assert!(
            selected.len() < baseline.len(),
            "{} >= {}",
            selected.len(),
            baseline.len()
        );
        let decoded = decode_tile(&selected, &reference, 0).unwrap();
        for p in PlaneIndex::ALL {
            let source = source.plane(p).view();
            let reconstruction = reconstruction.plane(p).view();
            let decoded = decoded.plane(p).view();
            for y in 0..source.height() {
                assert_eq!(source.row(y), reconstruction.row(y));
                assert_eq!(source.row(y), decoded.row(y));
            }
        }
    }

    #[test]
    fn forward_tiles_reconstruct_changed_and_skipped_blocks() {
        for (width, height) in [(8, 8), (64, 64), (72, 40)] {
            let mut reference = Picture::new(width, height, 0).unwrap();
            for p in PlaneIndex::ALL {
                let mut v = reference.plane_mut(p).view_mut();
                for y in 0..v.height() {
                    for (x, sample) in v.row_mut(y).iter_mut().enumerate() {
                        *sample = ((x * 37 + y * 11 + 19) % 256) as u8;
                    }
                }
            }
            let mut source = reference.clone();
            for p in PlaneIndex::ALL {
                let mut v = source.plane_mut(p).view_mut();
                for y in 0..v.height() {
                    for (x, sample) in v.row_mut(y).iter_mut().enumerate() {
                        if (x / 8 + y / 8) % 2 == 0 {
                            *sample = sample.wrapping_add(23);
                        }
                    }
                }
            }
            for qindex in [0, 1, 90, 140, 190, 255] {
                let (packet, reconstruction) = encode_tile(&source, &reference, qindex).unwrap();
                let decoded = decode_tile(&packet, &reference, qindex).unwrap();
                for p in PlaneIndex::ALL {
                    let expected = reconstruction.plane(p).view();
                    let actual = decoded.plane(p).view();
                    let original = source.plane(p).view();
                    for row in 0..expected.height() {
                        assert_eq!(expected.row(row), actual.row(row));
                        if qindex == 0 {
                            assert_eq!(expected.row(row), original.row(row));
                        }
                    }
                }
                let (skipped, reconstruction) =
                    encode_tile(&reference, &reference, qindex).unwrap();
                assert!(skipped.len() <= packet.len());
                for p in PlaneIndex::ALL {
                    let expected = reference.plane(p).view();
                    let actual = reconstruction.plane(p).view();
                    for row in 0..expected.height() {
                        assert_eq!(expected.row(row), actual.row(row));
                    }
                }
            }
        }
    }
}
