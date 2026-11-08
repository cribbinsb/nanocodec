//! Opt-in, test-only inspection of already gated VP9 IVF streams.
//! Re-encodes the same source through Tile and checks exact tile bytes and pixels
//! before reporting selected-vector, zero-coefficient and filter statistics.
use super::*;
use std::io::BufReader;

#[derive(Default)]
struct Counts {
    blocks: usize,
    zero_mv: usize,
    syntax_skip: usize,
    effective_skip: usize,
    nonzero_y: usize,
    coefficients_y: usize,
    nonzero_y_unfiltered_ref: usize,
    prediction_sse: u64,
    unfiltered_ref_sse: u64,
    source_before_sse: u64,
    source_after_sse: u64,
    filter_sse: u64,
    filter_pixels: usize,
    source_temporal_sse: u64,
}

fn luma_sse(a: &Picture, b: &Picture) -> u64 {
    a.plane(PlaneIndex::Y)
        .view()
        .rows()
        .flatten()
        .zip(b.plane(PlaneIndex::Y).view().rows().flatten())
        .map(|(&a, &b)| {
            let d = i64::from(a) - i64::from(b);
            (d * d) as u64
        })
        .sum()
}

fn block_counts(tile: &Tile<'_>, source: &Picture, unfiltered_ref: &Picture) -> Counts {
    let reference = tile.reference.expect("inter reference");
    let mut count = Counts::default();
    for y in (0..source.height()).step_by(8) {
        for x in (0..source.width()).step_by(8) {
            let index = y / 8 * (source.width() / 8) + x / 8;
            let vector = tile.vectors[index];
            count.blocks += 1;
            count.zero_mv += usize::from(vector == (0, 0));
            count.effective_skip += usize::from(tile.skipped[index]);
            let mut exact = true;
            for plane in PlaneIndex::ALL {
                let sub = usize::from(plane != PlaneIndex::Y);
                let size = 8 >> sub;
                let mut predicted = [0; 64];
                motion::predict_bilinear(
                    reference.plane(plane),
                    (x >> sub) as i32,
                    (y >> sub) as i32,
                    vector.0,
                    vector.1,
                    sub as u8,
                    size,
                    size,
                    &mut predicted,
                )
                .unwrap();
                let view = source.plane(plane).view();
                for (i, &sample) in predicted.iter().enumerate().take(size * size) {
                    exact &= sample == view.row((y >> sub) + i / size)[(x >> sub) + i % size];
                }
                if plane == PlaneIndex::Y {
                    let residual = std::array::from_fn(|i| {
                        i32::from(view.row(y + i / 8)[x + i % 8]) - i32::from(predicted[i])
                    });
                    count.prediction_sse += residual
                        .iter()
                        .map(|&v| (i64::from(v) * i64::from(v)) as u64)
                        .sum::<u64>();
                    let coeff = crate::dct8::quantize(&residual, tile.qindex);
                    let nonzero = coeff.iter().filter(|&&v| v != 0).count();
                    count.nonzero_y += usize::from(nonzero != 0);
                    count.coefficients_y += nonzero;
                    motion::predict_bilinear(
                        unfiltered_ref.plane(plane),
                        x as i32,
                        y as i32,
                        vector.0,
                        vector.1,
                        0,
                        8,
                        8,
                        &mut predicted,
                    )
                    .unwrap();
                    let residual = std::array::from_fn(|i| {
                        i32::from(view.row(y + i / 8)[x + i % 8]) - i32::from(predicted[i])
                    });
                    count.unfiltered_ref_sse += residual
                        .iter()
                        .map(|&v| (i64::from(v) * i64::from(v)) as u64)
                        .sum::<u64>();
                    count.nonzero_y_unfiltered_ref += usize::from(
                        crate::dct8::quantize(&residual, tile.qindex)
                            .iter()
                            .any(|&v| v != 0),
                    );
                }
            }
            count.syntax_skip += usize::from(exact);
        }
    }
    count
}

fn equal(a: &Picture, b: &Picture) {
    for plane in PlaneIndex::ALL {
        assert!(
            a.plane(plane)
                .view()
                .rows()
                .eq(b.plane(plane).view().rows())
        );
    }
}

#[test]
#[ignore = "requires VP9_DIAG_SOURCE and a previously full-gated VP9_DIAG_STREAM"]
#[allow(clippy::too_many_lines)] // One opt-in replay keeps frame state and assertions together.
fn gated_inter_statistics() {
    let source_path = std::env::var("VP9_DIAG_SOURCE").unwrap();
    let bytes = std::fs::read(std::env::var("VP9_DIAG_STREAM").unwrap()).unwrap();
    assert_eq!(&bytes[..4], b"DKIF");
    assert_eq!(&bytes[8..12], b"VP90");
    let width = usize::from(u16::from_le_bytes(bytes[12..14].try_into().unwrap()));
    let height = usize::from(u16::from_le_bytes(bytes[14..16].try_into().unwrap()));
    let mut input = BufReader::new(std::fs::File::open(source_path).unwrap());
    let mut source = Picture::new(width, height, 0).unwrap();
    let mut decoder = crate::stream::Decoder::new();
    let mut forced_decoder = crate::stream::Decoder::new();
    let mut forced_stream = bytes[..32].to_vec();
    let mut reference = None;
    let mut unfiltered = None;
    let mut previous_source = None;
    let mut offset = 32;
    let mut frame = 0;
    let mut qindex = 0;
    while offset < bytes.len() {
        let length = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
        offset += 12;
        let packet = &bytes[offset..offset + length];
        offset += length;
        assert!(nc_common::yuv::read_frame(&mut input, &mut source).unwrap());
        if frame == 0 {
            qindex = parse_keyframe(packet).unwrap().header.quantizer;
            assert!(qindex > 0);
        }
        let mut tile = Tile::new(
            width,
            height,
            Syntax::Write(BoolWriter::new()),
            Some(&source),
            qindex,
        )
        .unwrap();
        if let Some(reference) = &reference {
            tile.set_reference(reference);
            tile.set_inter_transform8(true);
        }
        tile.process().unwrap();
        let mut counts = unfiltered.as_ref().map(|p| block_counts(&tile, &source, p));
        let flags = tile.skipped.clone();
        let before = tile.reconstruction.clone();
        if frame == 0 {
            crate::filter::apply(&mut tile.reconstruction, qindex / 8, 0, &tile.skipped).unwrap();
        } else {
            crate::filter::apply_inter_blocks(
                &mut tile.reconstruction,
                qindex / 8,
                &tile.skipped,
                &tile.large_blocks,
            )
            .unwrap();
        }
        let Syntax::Write(writer) = tile.syntax else {
            unreachable!()
        };
        let tile_bytes = writer.finish();
        assert!(
            packet.ends_with(&tile_bytes),
            "frame{frame} tile differs from gated stream"
        );
        let forced_packet = if let Some(reference) = &reference {
            let mut forced = Tile::new(
                width,
                height,
                Syntax::Write(BoolWriter::new()),
                Some(&source),
                qindex,
            )
            .unwrap();
            forced.set_reference(reference);
            forced.set_inter_transform8(true);
            forced.diagnostic_skips = Some(flags);
            forced.process().unwrap();
            crate::filter::apply_inter_blocks(
                &mut forced.reconstruction,
                qindex / 8,
                &forced.skipped,
                &forced.large_blocks,
            )
            .unwrap();
            equal(&forced.reconstruction, &tile.reconstruction);
            let Syntax::Write(writer) = forced.syntax else {
                unreachable!()
            };
            let mut result = packet[..packet.len() - tile_bytes.len()].to_vec();
            result.extend(writer.finish());
            result
        } else {
            packet.to_vec()
        };
        equal(
            &forced_decoder.decode(&forced_packet).unwrap(),
            &tile.reconstruction,
        );
        forced_stream.extend((forced_packet.len() as u32).to_le_bytes());
        forced_stream.extend((frame as u64).to_le_bytes());
        forced_stream.extend(&forced_packet);
        equal(&tile.reconstruction, &decoder.decode(packet).unwrap());
        if let Some(c) = counts.as_mut() {
            c.source_before_sse = luma_sse(&source, &before);
            c.source_after_sse = luma_sse(&source, &tile.reconstruction);
            c.filter_sse = luma_sse(&before, &tile.reconstruction);
            c.filter_pixels = before
                .plane(PlaneIndex::Y)
                .view()
                .rows()
                .flatten()
                .zip(
                    tile.reconstruction
                        .plane(PlaneIndex::Y)
                        .view()
                        .rows()
                        .flatten(),
                )
                .filter(|(a, b)| a != b)
                .count();
            c.source_temporal_sse = luma_sse(&source, previous_source.as_ref().unwrap());
            println!(
                "VP9_DIAG q={qindex} f={frame} bytes={length} forced_bytes={} blocks={} mv0={} skip={} zero={} ynz={} coefficients={} ynz_unfiltered={} pred_sse={} pred_unfiltered_sse={} before_sse={} after_sse={} filter_sse={} filter_pixels={} temporal_sse={}",
                forced_packet.len(),
                c.blocks,
                c.zero_mv,
                c.syntax_skip,
                c.effective_skip,
                c.nonzero_y,
                c.coefficients_y,
                c.nonzero_y_unfiltered_ref,
                c.prediction_sse,
                c.unfiltered_ref_sse,
                c.source_before_sse,
                c.source_after_sse,
                c.filter_sse,
                c.filter_pixels,
                c.source_temporal_sse
            );
        }
        previous_source = Some(source.clone());
        unfiltered = Some(before);
        reference = Some(tile.reconstruction);
        frame += 1;
    }
    assert_eq!(frame, 16);
    if let Ok(path) = std::env::var("VP9_DIAG_OUTPUT") {
        std::fs::write(path, forced_stream).unwrap();
    }
}

#[test]
fn quantized_zero_skips_without_changing_reconstruction() {
    let mut reference = Picture::new(8, 8, 0).unwrap();
    let mut source = reference.clone();
    for plane in PlaneIndex::ALL {
        for y in 0..if plane == PlaneIndex::Y { 8 } else { 4 } {
            reference.plane_mut(plane).view_mut().row_mut(y).fill(100);
        }
        for y in 0..if plane == PlaneIndex::Y { 8 } else { 4 } {
            source.plane_mut(plane).view_mut().row_mut(y).fill(101);
        }
    }
    for qindex in [0, 240] {
        let mut tile = Tile::new(
            8,
            8,
            Syntax::Write(BoolWriter::new()),
            Some(&source),
            qindex,
        )
        .unwrap();
        tile.set_reference(&reference);
        tile.set_inter_transform8(qindex != 0);
        tile.process().unwrap();
        assert_eq!(tile.current_skip, qindex != 0);
        equal(
            &tile.reconstruction,
            if qindex == 0 { &source } else { &reference },
        );
    }
}

#[test]
fn inter_mode_tree_matches_original_libvpx() {
    const MODE_BYTES: [u8; 8] = [1, 186, 234, 210, 52, 144, 221, 168];
    let mut writer = BoolWriter::new();
    for probabilities in tables::INTER_MODES {
        for mode in 0..3 {
            writer.write(mode != 1, probabilities[0]);
            if mode != 1 {
                writer.write(mode == 2, probabilities[1]);
                if mode == 2 {
                    writer.write(true, probabilities[2]);
                }
            }
        }
    }
    assert_eq!(writer.finish(), MODE_BYTES);
}

#[test]
fn nearest_new_and_zero_modes_recover_vectors_and_context_counters() {
    for context in 0..7 {
        for predictor in [(0, 0), (16, -24)] {
            for (selected, counter) in [
                (predictor, 0),
                ((32, 16), 1),
                ((0, 0), if predictor == (0, 0) { 0 } else { 3 }),
            ] {
                let mut tile = Tile::new(8, 8, Syntax::Write(BoolWriter::new()), None, 96).unwrap();
                tile.inter_motion(0, predictor, selected, context).unwrap();
                assert_eq!(tile.motion_counters[0], counter);
                let Syntax::Write(writer) = tile.syntax else {
                    unreachable!()
                };
                let bytes = writer.finish();
                let mut decoded = Tile::new(
                    8,
                    8,
                    Syntax::Read(BoolReader::new(&bytes).unwrap()),
                    None,
                    96,
                )
                .unwrap();
                decoded.inter_motion(0, predictor, (0, 0), context).unwrap();
                assert_eq!(decoded.current_motion, selected);
                assert_eq!(decoded.motion_counters[0], counter);
            }
        }
    }
}

#[test]
fn larger_inter_blocks_code_luma_and_chroma_residuals() {
    let mut reference = Picture::new(32, 16, 0).unwrap();
    let mut source = reference.clone();
    for plane in PlaneIndex::ALL {
        let mut a = reference.plane_mut(plane).view_mut();
        let mut b = source.plane_mut(plane).view_mut();
        for y in 0..a.height() {
            a.row_mut(y).fill(100);
            b.row_mut(y).fill(110);
        }
    }
    for enabled in [false, true] {
        let mut tile =
            Tile::new(32, 16, Syntax::Write(BoolWriter::new()), Some(&source), 100).unwrap();
        tile.set_reference(&reference);
        tile.set_inter_transform8(true);
        tile.set_search_params(search::SearchParams {
            merge16_sse_per_lambda: if enabled { 32.0 } else { 0.0 },
            ..search::SearchParams::default()
        });
        tile.process().unwrap();
        assert!(tile.large_blocks.iter().all(|&v| v == enabled));
        assert!(tile.skipped.iter().all(|&v| !v));
        if enabled {
            assert!(tile.inter_coefficients8[4].iter().any(|&v| v != 0));
            assert!(tile.inter_coefficients8[5].iter().any(|&v| v != 0));
        }
        let Syntax::Write(writer) = tile.syntax else {
            unreachable!()
        };
        let bytes = writer.finish();
        let mut decoded = Tile::new(
            32,
            16,
            Syntax::Read(BoolReader::new(&bytes).unwrap()),
            None,
            100,
        )
        .unwrap();
        decoded.set_reference(&reference);
        decoded.set_inter_transform8(true);
        decoded.process().unwrap();
        assert_eq!(decoded.large_blocks, tile.large_blocks);
        equal(&decoded.reconstruction, &tile.reconstruction);
    }
}

#[test]
fn hostile_larger_inter_packets_preserve_reference_after_errors() {
    let mut source = Picture::new(32, 16, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = source.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            view.row_mut(y).fill(100);
        }
    }
    let key = encode_keyframe(&source, 160).unwrap();
    source = key.reconstruction.clone();
    for plane in PlaneIndex::ALL {
        let mut view = source.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for pixel in view.row_mut(y) {
                *pixel = pixel.saturating_add(8);
            }
        }
    }
    let mut tile = Tile::new(32, 16, Syntax::Write(BoolWriter::new()), Some(&source), 160).unwrap();
    tile.set_reference(&key.reconstruction);
    tile.set_inter_transform8(true);
    tile.process().unwrap();
    assert!(
        tile.large_blocks.iter().all(|&v| v),
        "fixture must emit 16x16 blocks"
    );
    assert!(
        tile.skipped.iter().all(|&v| !v),
        "fixture must include residual syntax"
    );
    let frame = crate::inter::encode_inter(&source, &key.reconstruction, 160).unwrap();
    let mut failures = 0;
    let truncated = (0..frame.packet.len()).map(|n| frame.packet[..n].to_vec());
    let valid = &frame.packet;
    let mutated = (0..valid.len()).flat_map(|i| {
        [1, 128, 255].map(move |mask| {
            let mut packet = valid.clone();
            packet[i] ^= mask;
            packet
        })
    });
    for damaged in truncated.chain(mutated) {
        let mut decoder = crate::stream::Decoder::new();
        decoder.decode(&key.packet).unwrap();
        match decoder.decode(&damaged) {
            Err(_) => {
                failures += 1;
                // A rejected P packet must leave the prior reference untouched.
                equal(
                    &decoder.decode(&frame.packet).unwrap(),
                    &frame.reconstruction,
                );
            }
            Ok(picture) => {
                assert_eq!((picture.width(), picture.height()), (32, 16));
                // Accepted corrupt syntax may alter pixels; a key must recover.
                decoder.decode(&key.packet).unwrap();
                equal(
                    &decoder.decode(&frame.packet).unwrap(),
                    &frame.reconstruction,
                );
            }
        }
    }
    assert!(failures >= frame.packet.len() / 2);
}
