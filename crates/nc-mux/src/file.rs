//! Whole files: the packets as they come, then the index.

use std::io::{Seek, Write};

use crate::error::Result;
use crate::mkv::MkvFile;
use crate::movie::{Container, Movie};
use crate::mp4::file::Mp4File;
use crate::packet::{AudioPacket, Intake, VideoPacket};

/// The container's part.
enum Format<W: Write + Seek> {
    Mp4(Mp4File<W>),
    Matroska(MkvFile<W>),
}

/// Writes one file to a seekable output: a file, or memory
/// (`std::io::Cursor<Vec<u8>>`). Its headers are completed (sizes, duration,
/// index) by [`Self::finish`]; without it the file cannot be read.
///
/// Give pictures in decoding order, and sound about where it belongs between
/// them: packets are stored in the order they come.
pub struct FileWriter<W: Write + Seek> {
    intake: Intake,
    format: Format<W>,
}

impl<W: Write + Seek> std::fmt::Debug for FileWriter<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileWriter")
            .field("intake", &self.intake)
            .finish_non_exhaustive()
    }
}

impl<W: Write + Seek> FileWriter<W> {
    /// A file of `movie` in `container`. Nothing is written before the first
    /// packet.
    ///
    /// # Errors
    ///
    /// A track the container cannot carry, or a malformed description.
    pub fn new(out: W, container: Container, movie: Movie) -> Result<Self> {
        Ok(Self {
            intake: Intake::new(movie, container)?,
            format: match container {
                Container::Mp4 => Format::Mp4(Mp4File::new(out)),
                Container::Matroska => Format::Matroska(MkvFile::new(out, false)),
                Container::WebM => Format::Matroska(MkvFile::new(out, true)),
            },
        })
    }

    /// Append the next picture in decoding order.
    ///
    /// # Errors
    ///
    /// A malformed packet or one out of order, which is not written; or an
    /// error of the output, after which the file is lost.
    pub fn write_video(&mut self, packet: &VideoPacket<'_>) -> Result<()> {
        let data = self.intake.video(packet)?;
        let movie = self.intake.movie();
        match &mut self.format {
            Format::Mp4(file) => file.write_video(movie.video.codec, packet, &data),
            Format::Matroska(file) => file.write_video(movie, self.intake.record()?, packet, &data),
        }
    }

    /// Append the next packet of sound.
    ///
    /// # Errors
    ///
    /// As [`Self::write_video`].
    pub fn write_audio(&mut self, packet: &AudioPacket<'_>) -> Result<()> {
        self.intake.audio(packet)?;
        let movie = self.intake.movie();
        match &mut self.format {
            Format::Mp4(file) => file.write_audio(movie.video.codec, packet),
            Format::Matroska(file) => file.write_audio(packet),
        }
    }

    /// Complete the file and return the output; the last picture shows until
    /// `end_pts`.
    ///
    /// # Errors
    ///
    /// No picture was given, nothing would be shown, or an error of the output.
    pub fn finish(self, end_pts: i64) -> Result<W> {
        let (movie, record) = (self.intake.movie(), self.intake.record()?);
        match self.format {
            Format::Mp4(file) => file.finish(movie, record, end_pts),
            Format::Matroska(file) => file.finish(end_pts),
        }
    }
}
