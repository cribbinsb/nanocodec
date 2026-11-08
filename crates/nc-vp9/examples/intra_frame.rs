//! One-frame VP9 adapter for nceval's streamed encode/reconstruction/hash gate.
//! Synthetic sources are generated in memory; recon and decode can target pipes.
use std::io::Write;

use nc_common::{Picture, PlaneIndex, yuv};
use nc_vp9::intra::{decode_keyframe, encode_keyframe};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn source(width: usize, height: usize, input: &str) -> Result<Picture> {
    let mut picture = Picture::new(width, height, 0)?;
    if let Some(kind) = input.strip_prefix("synthetic:") {
        if !matches!(kind, "black" | "white" | "gray" | "ramp" | "noise") {
            return Err("unknown synthetic source".into());
        }
        let mut state = 17u32;
        for index in PlaneIndex::ALL {
            let mut plane = picture.plane_mut(index).view_mut();
            for y in 0..plane.height() {
                for (x, sample) in plane.row_mut(y).iter_mut().enumerate() {
                    *sample = match kind {
                        "black" => 0,
                        "white" => 255,
                        "gray" => 128,
                        "noise" => {
                            state ^= state << 13;
                            state ^= state >> 17;
                            state ^= state << 5;
                            state as u8
                        }
                        _ => match index {
                            PlaneIndex::Y => (5 * x + 3 * y) as u8,
                            PlaneIndex::U => 100,
                            PlaneIndex::V => 155,
                        },
                    };
                }
            }
        }
    } else if !yuv::read_frame(&mut std::fs::File::open(input)?, &mut picture)? {
        return Err("empty input".into());
    }
    Ok(picture)
}

fn write_ivf(path: &str, width: u16, height: u16, packet: &[u8]) -> Result<()> {
    let mut file = std::fs::File::create(path)?;
    file.write_all(b"DKIF\x00\x00\x20\x00VP90")?;
    file.write_all(&width.to_le_bytes())?;
    file.write_all(&height.to_le_bytes())?;
    for value in [30u32, 1, 1, 0] {
        file.write_all(&value.to_le_bytes())?;
    }
    file.write_all(&u32::try_from(packet.len())?.to_le_bytes())?;
    file.write_all(&0u64.to_le_bytes())?;
    file.write_all(packet)?;
    Ok(())
}

fn decode(args: &[String]) -> Result<()> {
    if args.len() != 7
        || args[1] != "--codec"
        || args[2] != "vp9"
        || args[3] != "--input"
        || args[5] != "--output"
    {
        return Err("decode --codec vp9 --input FRAME.ivf --output RECON".into());
    }
    let data = std::fs::read(&args[4])?;
    if data.len() < 44
        || &data[..4] != b"DKIF"
        || &data[4..8] != b"\x00\x00\x20\x00"
        || &data[8..12] != b"VP90"
        || data[24..28] != 1u32.to_le_bytes()
    {
        return Err("example decoder requires a one-frame VP90 IVF stream".into());
    }
    let size = u32::from_le_bytes(data[32..36].try_into()?) as usize;
    if size != data.len() - 44 {
        return Err("invalid IVF frame length".into());
    }
    let decoded = decode_keyframe(&data[44..])?;
    let width = usize::from(u16::from_le_bytes(data[12..14].try_into()?));
    let height = usize::from(u16::from_le_bytes(data[14..16].try_into()?));
    if (decoded.width(), decoded.height()) != (width, height) {
        return Err("IVF dimensions disagree with VP9 header".into());
    }
    yuv::write_frame(&mut std::fs::File::create(&args[6])?, &decoded)?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "decode") {
        return decode(&args);
    }
    if args.len() != 6 {
        return Err(
            "usage: intra_frame WIDTH HEIGHT INPUT.yuv|synthetic:KIND OUTPUT.ivf QINDEX RECON"
                .into(),
        );
    }
    let picture = source(args[0].parse()?, args[1].parse()?, &args[2])?;
    let encoded = encode_keyframe(&picture, args[4].parse()?)?;
    write_ivf(
        &args[3],
        picture.width() as u16,
        picture.height() as u16,
        &encoded.packet,
    )?;
    yuv::write_frame(
        &mut std::fs::File::create(&args[5])?,
        &encoded.reconstruction,
    )?;
    Ok(())
}
