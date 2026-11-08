//! Re-emit a raw VP9 keyframe's uncompressed header for external decoder checks.
//! The reference encoder's compressed header and tile are retained unchanged.

use nc_vp9::bool_coder::BoolReader;
use nc_vp9::header::{parse_keyframe, write_keyframe};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let input = args
        .next()
        .ok_or("usage: rewrite_keyframe INPUT.vp9 OUTPUT.vp9")?;
    let output = args.next().ok_or("missing output")?;
    let packet = std::fs::read(input)?;
    let frame = parse_keyframe(&packet)?;
    BoolReader::new(frame.compressed_header)?;
    BoolReader::new(frame.tile)?;
    let mut rewritten = write_keyframe(&frame.header, frame.compressed_header.len())?;
    rewritten.extend_from_slice(frame.compressed_header);
    rewritten.extend_from_slice(frame.tile);
    std::fs::write(output, rewritten)?;
    println!(
        "{}x{} qindex={} compressed_header={} tile={}",
        frame.header.width,
        frame.header.height,
        frame.header.quantizer,
        frame.compressed_header.len(),
        frame.tile.len()
    );
    Ok(())
}
