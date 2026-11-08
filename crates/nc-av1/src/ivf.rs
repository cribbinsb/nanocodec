//! IVF container writer: the simple framing aomdec, dav1d and ffmpeg read.
//!
//! Layout (all little-endian): a 32-byte file header, then per frame a
//! 12-byte header (payload size, 64-bit timestamp) and the payload (one AV1
//! temporal unit).

use std::io::{self, Write};

const FILE_HEADER_LEN: u16 = 32;
const FOURCC_AV1: &[u8; 4] = b"AV01";

/// Writes an IVF stream to any [`Write`].
#[derive(Debug)]
pub struct IvfWriter<W: Write> {
    out: W,
}

impl<W: Write> IvfWriter<W> {
    /// Write the file header. `frame_count` is informational; decoders
    /// read until end of file. The time base is `fps_den / fps_num` seconds.
    ///
    /// # Errors
    ///
    /// Any error of the underlying writer.
    pub fn new(
        mut out: W,
        width: u16,
        height: u16,
        fps_num: u32,
        fps_den: u32,
        frame_count: u32,
    ) -> io::Result<Self> {
        out.write_all(b"DKIF")?;
        out.write_all(&0u16.to_le_bytes())?; // version
        out.write_all(&FILE_HEADER_LEN.to_le_bytes())?;
        out.write_all(FOURCC_AV1)?;
        out.write_all(&width.to_le_bytes())?;
        out.write_all(&height.to_le_bytes())?;
        out.write_all(&fps_num.to_le_bytes())?; // time base denominator
        out.write_all(&fps_den.to_le_bytes())?; // time base numerator
        out.write_all(&frame_count.to_le_bytes())?;
        out.write_all(&0u32.to_le_bytes())?; // unused
        Ok(Self { out })
    }

    /// Append one frame with presentation timestamp `pts` (in time-base units).
    ///
    /// # Errors
    ///
    /// Any error of the underlying writer.
    pub fn write_frame(&mut self, data: &[u8], pts: u64) -> io::Result<()> {
        let size = u32::try_from(data.len())
            .map_err(|_| io::Error::other("IVF frame larger than 4 GiB"))?;
        self.out.write_all(&size.to_le_bytes())?;
        self.out.write_all(&pts.to_le_bytes())?;
        self.out.write_all(data)
    }

    /// Flush and return the underlying writer.
    ///
    /// # Errors
    ///
    /// Any error flushing the underlying writer.
    pub fn finish(mut self) -> io::Result<W> {
        self.out.flush()?;
        Ok(self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_is_32_bytes_and_frames_are_prefixed() {
        let mut ivf = IvfWriter::new(Vec::new(), 64, 48, 30, 1, 1).unwrap();
        ivf.write_frame(&[1, 2, 3], 0).unwrap();
        let bytes = ivf.finish().unwrap();
        assert_eq!(&bytes[..4], b"DKIF");
        assert_eq!(bytes.len(), 32 + 12 + 3);
        assert_eq!(&bytes[32..36], &3u32.to_le_bytes());
    }
}
