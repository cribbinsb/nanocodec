//! One-frame VP9 adapter for nceval's streamed encode/reconstruction/hash gate.
//! Synthetic sources are generated in memory; recon and decode can target pipes.
use std::io::Write;

use nc_common::{Picture, PlaneIndex, yuv};
use nc_vp9::stream::{Decoder, Encoder};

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
    if data.len() < 32 || &data[..8] != b"DKIF\x00\x00\x20\x00" || &data[8..12] != b"VP90" {
        return Err("example decoder requires VP90 IVF".into());
    }
    let mut decoder = Decoder::new();
    let mut output = std::fs::File::create(&args[6])?;
    let mut offset = 32;
    while offset < data.len() {
        let header = data
            .get(offset..offset + 12)
            .ok_or("truncated IVF frame header")?;
        let size = u32::from_le_bytes(header[..4].try_into()?) as usize;
        offset += 12;
        let packet = data
            .get(offset..offset + size)
            .ok_or("truncated IVF packet")?;
        let decoded = decoder.decode(packet)?;
        yuv::write_frame(&mut output, &decoded)?;
        offset += size;
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "decode") {
        return decode(&args);
    }
    if !(6..=7).contains(&args.len()) {
        return Err(
            "usage: intra_frame WIDTH HEIGHT INPUT|synthetic:KIND OUTPUT.ivf QINDEX RECON [FRAMES]"
                .into(),
        );
    }
    let original = source(args[0].parse()?, args[1].parse()?, &args[2])?;
    let matrix = args.get(6).is_some_and(|s| s == "matrix");
    let frames: u32 = if matrix {
        160
    } else {
        args.get(6).map_or(Ok(1), |s| s.parse())?
    };
    if frames == 0 || frames > 300 {
        return Err("frame count outside 1..300".into());
    }
    let mut file = std::fs::File::create(&args[3])?;
    file.write_all(b"DKIF\x00\x00\x20\x00VP90")?;
    file.write_all(&(original.width() as u16).to_le_bytes())?;
    file.write_all(&(original.height() as u16).to_le_bytes())?;
    for value in [30u32, 1, frames, 0] {
        file.write_all(&value.to_le_bytes())?;
    }
    let mut reconstruction = std::fs::File::create(&args[5])?;
    let mut encoder = Encoder::new();
    for frame in 0..frames {
        let position = if matrix { frame % 8 } else { frame };
        let qindex = if matrix {
            [0, 1, 100, 255][(frame / 8 % 4) as usize]
        } else {
            args[4].parse()?
        };
        let mut picture = if matrix {
            let kind = ["black", "white", "gray", "ramp", "noise"][(frame / 32) as usize];
            source(
                original.width(),
                original.height(),
                &format!("synthetic:{kind}"),
            )?
        } else {
            original.clone()
        };
        if position != 0 {
            // Deterministic temporal changes exercise residuals and reference resets.
            let mut plane = picture.plane_mut(PlaneIndex::Y).view_mut();
            for y in 0..plane.height() {
                for sample in plane.row_mut(y) {
                    *sample = sample.wrapping_add((position * 3) as u8);
                }
            }
        }
        let encoded = encoder.encode(&picture, qindex, position == 0 || position == 5)?;
        file.write_all(&u32::try_from(encoded.packet.len())?.to_le_bytes())?;
        file.write_all(&u64::from(frame).to_le_bytes())?;
        file.write_all(&encoded.packet)?;
        yuv::write_frame(&mut reconstruction, &encoded.reconstruction)?;
    }
    Ok(())
}
