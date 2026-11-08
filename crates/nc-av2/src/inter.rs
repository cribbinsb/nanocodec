//! Forward AV2 prediction: one previous picture, GLOBALMV or quarter-pel NEWMV.
//!
//! Reuses the intra path's transform reconstruction and coefficient contexts.
//! Every block is predicted from the previous reconstructed picture; a block
//! whose quantized residuals vanish carries skip syntax and no coefficients.
use crate::{
    coeff, entropy,
    intra::{self, Tile},
    motion, mv_refs, partition,
    search::Search,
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
    encode_tile_impl(source, reference, qindex, false)
}

fn encode_tile_impl(
    source: &Picture,
    reference: &Picture,
    qindex: u8,
    use_motion: bool,
) -> Result<(Vec<u8>, Picture)> {
    check_reference(source, reference)?;
    let (width, height) = (source.width(), source.height());
    let mut tile = Tile::new(width, height, qindex)?;
    let dsp = Dsp::new();
    let mut writer = entropy::Writer::new();
    let mut references = mv_refs::ReferenceGrid::new(width, height)?;
    let search = use_motion.then(|| Search::new(qindex));
    let mut above = vec![false; width / 8];
    let mut left = vec![false; height / 8];
    partition::write_8x8(&mut writer, width, height, |writer, x, y| {
        let candidates = references.candidates(x, y)?;
        let vector = search.as_ref().map_or((0, 0), |search| {
            search.find(source, reference, x, y, candidates.vectors)
        });
        let is_new = vector != (0, 0);
        let blocks = intra::blocks(x, y);
        let mut coefficients = [[0; 16]; 6];
        let mut predictions = [[0; 16]; 6];
        for (index, &(plane, bx, by)) in blocks.iter().enumerate() {
            predictions[index] = prediction(&dsp, reference, plane, bx, by, vector)?;
            let view = source.plane(PlaneIndex::ALL[plane]).view();
            let residual = std::array::from_fn(|i| {
                i32::from(view.row(by + i / 4)[bx + i % 4]) - predictions[index][i]
            });
            coefficients[index] = if residual.iter().all(|&v| v == 0) {
                [0; 16]
            } else {
                transform::quantize(&residual, qindex)?
            };
        }
        let skip = coefficients.iter().flatten().all(|&c| c == 0);
        let skip_context = skip_context(&above, &left, x, y);
        writer.fixed(1, &IS_INTER)?;
        writer.fixed(usize::from(skip), &SKIP[skip_context])?;
        mv_refs::write_mode(writer, candidates.mode_context, is_new)?;
        if is_new {
            mv_refs::write_drl(writer, candidates, 0)?;
            motion::write_mv(
                writer,
                vector.0 - candidates.vectors[0].0,
                vector.1 - candidates.vectors[0].1,
            )?;
        }
        if !skip {
            if qindex == 0 {
                writer.fixed(0, &[16384, 0])?;
            } else {
                partition::write_inter_tx4_partition(writer)?;
            }
        }
        let mut u_nonzero = false;
        for (index, &(plane, bx, by)) in blocks.iter().enumerate() {
            if !skip {
                let mut context = tile.context(plane, bx, by, u_nonzero);
                context.is_inter = true;
                coeff::write(writer, &coefficients[index], qindex, context)?;
            }
            if plane == 1 {
                u_nonzero = coefficients[index].iter().any(|&c| c != 0);
            }
            tile.reconstruct(plane, bx, by, &predictions[index], &coefficients[index])?;
        }
        references.commit(x, y, vector, is_new)?;
        above[x / 8] = skip;
        left[y / 8] = skip;
        Ok(())
    })?;
    Ok((writer.finish(), tile.reconstruction))
}

/// Read a single-reference GLOBALMV/NEWMV tile against its previous picture.
/// # Errors
/// Rejects unsupported modes, malformed coefficients and invalid dimensions.
pub fn decode_tile(data: &[u8], reference: &Picture, qindex: u8) -> Result<Picture> {
    let (width, height) = (reference.width(), reference.height());
    let mut tile = Tile::new(width, height, qindex)?;
    let dsp = Dsp::new();
    let mut reader = entropy::Reader::new(data)?;
    let mut references = mv_refs::ReferenceGrid::new(width, height)?;
    let mut above = vec![false; width / 8];
    let mut left = vec![false; height / 8];
    partition::read_8x8(&mut reader, width, height, |reader, x, y| {
        let candidates = references.candidates(x, y)?;
        let skip_context = skip_context(&above, &left, x, y);
        if reader.fixed(&IS_INTER)? != 1 {
            return Err(DecodeError::Unsupported(
                "AV2 intra block inside forward tile",
            ));
        }
        let skip = reader.fixed(&SKIP[skip_context])? != 0;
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
                if reader.fixed(&[16384, 0])? != 0 {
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
    encode_inter_impl(source, reference, qindex, order_hint, false)
}

/// Encode a forward packet using bounded even-pixel motion search.
/// # Errors
/// Rejects incompatible pictures or unsupported syntax constraints.
pub fn encode_inter_motion(
    source: &Picture,
    reference: &Picture,
    qindex: u8,
    order_hint: u16,
) -> Result<intra::EncodedFrame> {
    encode_inter_impl(source, reference, qindex, order_hint, true)
}
fn encode_inter_impl(
    source: &Picture,
    reference: &Picture,
    qindex: u8,
    order_hint: u16,
    use_motion: bool,
) -> Result<intra::EncodedFrame> {
    let (tile, reconstruction) = encode_tile_impl(source, reference, qindex, use_motion)?;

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
