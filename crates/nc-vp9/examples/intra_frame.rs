//! Encode one raw I420 frame and write both encoder/decoder reconstructions.
use nc_common::{Picture, yuv};
use nc_vp9::intra::{decode_keyframe, encode_keyframe};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if !(4..=5).contains(&args.len()) {
        return Err("usage: intra_frame WIDTH HEIGHT INPUT.yuv OUTPUT_PREFIX [QINDEX]".into());
    }
    let mut picture = Picture::new(args[0].parse()?, args[1].parse()?, 0)?;
    if !yuv::read_frame(&mut std::fs::File::open(&args[2])?, &mut picture)? {
        return Err("empty input".into());
    }
    let encoded = encode_keyframe(&picture, args.get(4).map_or(Ok(0), |q| q.parse())?)?;
    let prefix = &args[3];
    std::fs::write(format!("{prefix}.vp9"), &encoded.packet)?;
    yuv::write_frame(
        &mut std::fs::File::create(format!("{prefix}.recon.yuv"))?,
        &encoded.reconstruction,
    )?;
    let decoded = decode_keyframe(&encoded.packet)?;
    yuv::write_frame(
        &mut std::fs::File::create(format!("{prefix}.decoded.yuv"))?,
        &decoded,
    )?;
    println!(
        "{}x{}: {} bytes",
        picture.width(),
        picture.height(),
        encoded.packet.len()
    );
    Ok(())
}
