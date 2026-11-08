//! Container framing of our streams: IVF frames (AV1/VP9) and Annex-B access
//! units (H.264, HEVC), read with bounded memory per frame.
//!
//! Annex-B parameter sets are attached to the following VCL NAL: the emitted
//! subset has exactly one slice per picture and needs no frame-number
//! heuristics.

use std::io::{self, BufRead, Write};

use nc_encoder::Codec;

/// Bounds memory per compressed frame, not the length of the input movie.
pub(crate) const MAX_PACKET_BYTES: usize = 64 * 1024 * 1024;
const MAX_PARAMETER_NALS: usize = 16;
/// IVF file header size.
pub(crate) const IVF_HEADER_BYTES: usize = 32;
/// IVF per-frame header size (size and timestamp).
pub(crate) const IVF_FRAME_HEADER_BYTES: usize = 12;
/// Byte offset of the frame count in the IVF file header.
pub(crate) const IVF_FRAME_COUNT_OFFSET: usize = 24;
const ANNEX_B_PREFIX: [u8; 4] = [0, 0, 0, 1];

/// A validated IVF file header.
pub(crate) struct IvfHeader {
    /// The header as read.
    pub bytes: [u8; IVF_HEADER_BYTES],
    /// Picture size the container declares.
    pub width: usize,
    /// Picture height the container declares.
    pub height: usize,
}

/// One IVF frame: its header (size, timestamp) and payload.
pub(crate) struct IvfFrame<'a> {
    pub header: &'a [u8; IVF_FRAME_HEADER_BYTES],
    pub packet: &'a [u8],
}

/// Read an AV1 or VP9 IVF file, calling `visit` with the header and every frame;
/// returns the number of frames.
pub(crate) fn read_ivf<R: BufRead>(
    input: &mut R,
    mut visit: impl FnMut(&IvfHeader, IvfFrame<'_>) -> Result<(), String>,
) -> Result<u64, String> {
    let mut header = [0; IVF_HEADER_BYTES];
    input
        .read_exact(&mut header)
        .map_err(|error| format!("truncated IVF header: {error}"))?;
    if &header[..4] != b"DKIF"
        || header[4..6] != [0, 0]
        || u16::from_le_bytes([header[6], header[7]]) as usize != IVF_HEADER_BYTES
        || !matches!(&header[8..12], b"AV01" | b"VP90" | b"AV02")
    {
        return Err("unsupported IVF header (expected version 0 AV01, AV02 or VP90)".into());
    }
    let width = usize::from(u16::from_le_bytes([header[12], header[13]]));
    let height = usize::from(u16::from_le_bytes([header[14], header[15]]));
    if width == 0 || height == 0 || header[16..20] == [0; 4] || header[20..24] == [0; 4] {
        return Err("invalid IVF dimensions or time base".into());
    }
    let header = IvfHeader {
        bytes: header,
        width,
        height,
    };
    let mut count = 0;
    while !input
        .fill_buf()
        .map_err(|error| error.to_string())?
        .is_empty()
    {
        let mut frame_header = [0; IVF_FRAME_HEADER_BYTES];
        input
            .read_exact(&mut frame_header)
            .map_err(|error| format!("truncated IVF frame header: {error}"))?;
        let size = u32::from_le_bytes(
            frame_header[..4]
                .try_into()
                .map_err(|_| "invalid IVF frame header")?,
        ) as usize;
        if size == 0 || size > MAX_PACKET_BYTES {
            return Err("IVF frame exceeds 64 MiB limit or is empty".into());
        }
        let mut packet = vec![0; size];
        input
            .read_exact(&mut packet)
            .map_err(|error| format!("truncated IVF frame payload: {error}"))?;
        // Timestamps and the nonzero time base are deliberately independent
        // of decoding; neither a fixed frame rate nor timestamp step is assumed.
        let frame = IvfFrame {
            header: &frame_header,
            packet: &packet,
        };
        visit(&header, frame)?;
        count += 1;
    }
    Ok(count)
}

/// Read an H.264 or HEVC Annex-B stream, calling `visit` with every access
/// unit (its parameter sets and one slice, start codes included); returns
/// the number of access units.
pub(crate) fn read_annex_b<R: BufRead>(
    codec: Codec,
    input: &mut R,
    mut visit: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<u64, String> {
    let mut reader = AnnexBReader::new(input, MAX_PACKET_BYTES);
    let mut packet = Vec::new();
    let mut parameter_count = 0;
    let mut count = 0;
    while let Some(nal) = reader.next_nal()? {
        let vcl = match codec {
            Codec::H264 => match nal[0] & 31 {
                1 | 5 => true,
                7 | 8 => false,
                _ => return Err("unsupported H264 NAL type outside emitted subset".into()),
            },
            Codec::Hevc => {
                if nal.len() < 2 {
                    return Err("truncated HEVC NAL header".into());
                }
                match (nal[0] >> 1) & 63 {
                    0 | 1 | 19 => true,
                    32..=34 => false,
                    _ => return Err("unsupported HEVC NAL type outside emitted subset".into()),
                }
            }
            Codec::Av1 | Codec::Vp9 | Codec::Av2 => {
                return Err("AV1/AV2/VP9 input must be IVF".into());
            }
        };
        if packet.len() > MAX_PACKET_BYTES - ANNEX_B_PREFIX.len()
            || nal.len() > MAX_PACKET_BYTES - ANNEX_B_PREFIX.len() - packet.len()
        {
            return Err("Annex-B access unit exceeds 64 MiB limit".into());
        }
        packet.extend_from_slice(&ANNEX_B_PREFIX);
        packet.extend_from_slice(&nal);
        if vcl {
            visit(&packet)?;
            count += 1;
            packet.clear();
            parameter_count = 0;
        } else {
            parameter_count += 1;
            if parameter_count > MAX_PARAMETER_NALS {
                return Err("too many parameter NALs before picture".into());
            }
        }
    }
    if !packet.is_empty() {
        return Err("Annex-B stream ended without a picture after parameter sets".into());
    }
    Ok(count)
}

/// Keeps only one bounded NAL. Pending zeros allow start codes to straddle
/// arbitrary reader chunks and exclude Annex-B `trailing_zero_8bits`.
struct AnnexBReader<R> {
    input: R,
    started: bool,
    ended: bool,
    limit: usize,
}
impl<R: BufRead> AnnexBReader<R> {
    fn new(input: R, limit: usize) -> Self {
        Self {
            input,
            started: false,
            ended: false,
            limit,
        }
    }
    fn byte(&mut self) -> Result<Option<u8>, String> {
        let byte = self
            .input
            .fill_buf()
            .map_err(|error| error.to_string())?
            .first()
            .copied();
        if byte.is_some() {
            self.input.consume(1);
        }
        Ok(byte)
    }
    fn start(&mut self) -> Result<bool, String> {
        let mut zeros = 0;
        while let Some(byte) = self.byte()? {
            if byte == 0 {
                zeros += 1;
                if zeros > self.limit {
                    return Err("Annex-B prefix exceeds allocation limit".into());
                }
            } else if byte == 1 && zeros >= 2 {
                self.started = true;
                return Ok(true);
            } else {
                return Err("missing Annex-B start code or leading garbage".into());
            }
        }
        if zeros != 0 {
            return Err("truncated Annex-B start code".into());
        }
        Ok(false)
    }
    fn next_nal(&mut self) -> Result<Option<Vec<u8>>, String> {
        if self.ended || (!self.started && !self.start()?) {
            return Ok(None);
        }
        let mut nal = Vec::new();
        let mut zeros = 0;
        while let Some(byte) = self.byte()? {
            if byte == 1 && zeros >= 2 {
                if nal.is_empty() {
                    return Err("empty Annex-B NAL".into());
                }
                return Ok(Some(nal));
            }
            if byte == 0 {
                zeros += 1;
                if zeros > self.limit {
                    return Err("Annex-B zero run exceeds allocation limit".into());
                }
            } else {
                if nal.len() + zeros >= self.limit {
                    return Err("Annex-B NAL exceeds allocation limit".into());
                }
                nal.resize(nal.len() + zeros, 0);
                zeros = 0;
                nal.push(byte);
            }
        }
        self.ended = true;
        if nal.is_empty() {
            return Err("empty Annex-B NAL".into());
        }
        Ok(Some(nal))
    }
}

/// IVF writer shared by CLI AV1 and VP9, with an explicit codec identifier.
pub(crate) struct IvfWriter<W: Write> {
    out: W,
}
impl<W: Write> IvfWriter<W> {
    pub fn new(
        mut out: W,
        codec: Codec,
        width: u16,
        height: u16,
        fps_num: u32,
        fps_den: u32,
        count: u32,
    ) -> io::Result<Self> {
        let fourcc = match codec {
            Codec::Av1 => b"AV01",
            Codec::Vp9 => b"VP90",
            Codec::Av2 => b"AV02",
            _ => return Err(io::Error::other("codec does not use IVF")),
        };
        out.write_all(b"DKIF\x00\x00\x20\x00")?;
        out.write_all(fourcc)?;
        out.write_all(&width.to_le_bytes())?;
        out.write_all(&height.to_le_bytes())?;
        for value in [fps_num, fps_den, count, 0] {
            out.write_all(&value.to_le_bytes())?;
        }
        Ok(Self { out })
    }
    pub fn write_frame(&mut self, data: &[u8], pts: u64) -> io::Result<()> {
        let size =
            u32::try_from(data.len()).map_err(|_| io::Error::other("IVF frame exceeds 4GiB"))?;
        self.out.write_all(&size.to_le_bytes())?;
        self.out.write_all(&pts.to_le_bytes())?;
        self.out.write_all(data)
    }
    pub fn finish(mut self) -> io::Result<W> {
        self.out.flush()?;
        Ok(self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Cursor};
    #[test]
    fn annex_b_start_codes_cross_every_reader_boundary() {
        let data = [
            0, 0, 0, 1, 0x67, 2, 0, 0, 3, 1, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4, 0, 0,
        ];
        for capacity in 1..9 {
            let input = BufReader::with_capacity(capacity, Cursor::new(data));
            let mut reader = AnnexBReader::new(input, 64);
            assert_eq!(reader.next_nal().unwrap().unwrap(), [0x67, 2, 0, 0, 3, 1]);
            assert_eq!(reader.next_nal().unwrap().unwrap(), [0x68, 3]);
            assert_eq!(reader.next_nal().unwrap().unwrap(), [0x65, 4]);
            assert!(reader.next_nal().unwrap().is_none());
        }
    }
    #[test]
    fn annex_b_rejects_garbage_empty_units_and_oversized_nals() {
        for input in [
            vec![1, 2, 3],
            vec![0, 0],
            vec![0, 0, 1],
            vec![0, 0, 1, 0, 0, 1],
            vec![0, 0, 1, 0x65, 2, 3, 4, 5, 6, 7],
        ] {
            assert!(AnnexBReader::new(Cursor::new(input), 5).next_nal().is_err());
        }
        let mut reader = AnnexBReader::new(
            Cursor::new([0, 0, 1, 0x65, 2, 3, 4, 5, 0, 0, 1, 0x61, 8]),
            5,
        );
        assert_eq!(reader.next_nal().unwrap().unwrap(), [0x65, 2, 3, 4, 5]);
        assert_eq!(reader.next_nal().unwrap().unwrap(), [0x61, 8]);
    }
}
