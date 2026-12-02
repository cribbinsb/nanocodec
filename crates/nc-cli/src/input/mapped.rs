//! A raw input file read in place: the file is memory-mapped once and each
//! frame is a slice of the mapping, so no frame is ever read into a buffer.
//!
//! This holds the CLI's one `unsafe` call (`Mmap::map`, CLAUDE.md "`unsafe`
//! is confined"): mapping a file is unsafe because the mapped bytes change
//! if another process writes or truncates the file while it is mapped.

use std::fs::File;
use std::path::Path;

use memmap2::Mmap;

use crate::stdio;

/// The mapped input and the read position.
pub(super) struct MappedInput {
    map: Mmap,
    /// Byte offset of the next frame.
    offset: usize,
}

impl MappedInput {
    /// Map `path` if it is a regular file (`None` for stdin, a pipe, a FIFO
    /// or a device, which are streamed instead).
    pub(super) fn open(path: &Path) -> Result<Option<Self>, String> {
        if stdio::is_stdio(path) {
            return Ok(None);
        }
        let error = |e: std::io::Error| format!("{}: {e}", path.display());
        let file = File::open(path).map_err(error)?;
        if !file.metadata().map_err(error)?.is_file() {
            return Ok(None);
        }
        // SAFETY: the encoder only reads the mapping, through `&[u8]` slices
        // that live no longer than the `Mmap`. The input is a finished raw
        // video file that nothing writes while it is encoded (the same
        // contract `read` relies on to see consistent frames); if another
        // process truncated it anyway, a read past the new end raises SIGBUS
        // and the encode stops, it does not read other memory.
        #[allow(unsafe_code)]
        let map = unsafe { Mmap::map(&file) }.map_err(error)?;
        // Frames are read front to back once: ask for read-ahead, so the
        // kernel maps pages in large runs ahead of the encoder.
        #[cfg(unix)]
        map.advise(memmap2::Advice::Sequential).map_err(error)?;
        Ok(Some(Self { map, offset: 0 }))
    }

    /// The next frame of `bytes` bytes, `None` at the end of the input; an
    /// error for a truncated last frame (as `yuv::read_frame`).
    pub(super) fn next_frame(&mut self, bytes: usize) -> Result<Option<&[u8]>, String> {
        let start = self.offset;
        match self.map.len().saturating_sub(start) {
            0 => Ok(None),
            left if left >= bytes => {
                self.offset = start + bytes;
                Ok(Some(&self.map[start..self.offset]))
            }
            got => Err(format!(
                "truncated input frame: expected {bytes} bytes, got {got}"
            )),
        }
    }

    /// The frame `ahead` frames after the next one, without moving the read
    /// position; `None` if the input ends before it (or within it: a
    /// truncated frame is reported when it is read in turn).
    pub(super) fn peek_frame(&self, ahead: usize, bytes: usize) -> Option<&[u8]> {
        let start = self.offset + ahead * bytes;
        self.map.get(start..start + bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::MappedInput;
    use std::path::Path;

    /// `data` as a mapped file; the file is removed at once (the mapping
    /// stays valid).
    fn mapped(name: &str, data: &[u8]) -> MappedInput {
        let path = std::env::temp_dir().join(format!(
            "nanocodec-cli-mapped-{}-{name}",
            std::process::id()
        ));
        std::fs::write(&path, data).unwrap();
        let input = MappedInput::open(&path)
            .unwrap()
            .expect("a regular file maps");
        std::fs::remove_file(&path).unwrap();
        input
    }

    #[test]
    fn frames_end_cleanly_and_refuse_a_truncated_last_frame() {
        let mut whole = mapped("whole.yuv", &[1, 2, 3, 4, 5, 6]);
        assert_eq!(whole.peek_frame(1, 3), Some(&[4, 5, 6][..]));
        assert_eq!(whole.next_frame(3), Ok(Some(&[1, 2, 3][..])));
        assert_eq!(whole.peek_frame(1, 3), None);
        assert_eq!(whole.next_frame(3), Ok(Some(&[4, 5, 6][..])));
        assert_eq!(whole.next_frame(3), Ok(None));
        let mut truncated = mapped("truncated.yuv", &[1, 2, 3, 4]);
        assert!(truncated.next_frame(3).unwrap().is_some());
        assert!(truncated.next_frame(3).is_err());
    }

    #[test]
    fn an_empty_file_has_no_frames() {
        assert_eq!(mapped("empty.yuv", &[]).next_frame(3), Ok(None));
    }

    #[test]
    fn stdin_is_not_mapped() {
        assert!(MappedInput::open(Path::new("-")).unwrap().is_none());
    }
}
