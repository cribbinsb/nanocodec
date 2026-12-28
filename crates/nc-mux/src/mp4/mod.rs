//! MP4 output (ISO/IEC 14496-12, with 14496-15 for H.264/HEVC/VVC, the
//! AV1-ISOBMFF, VP-codec-ISOBMFF and Opus-in-ISOBMFF bindings): a whole file
//! ([`file`]) or a start segment and fragments ([`fragment`]), of the same
//! boxes ([`boxes`]) and track headers ([`track`]).

mod boxes;
pub(crate) mod file;
pub(crate) mod fragment;
mod track;

/// The picture track's `track_ID`.
const VIDEO_TRACK: u32 = 1;
/// The sound track's `track_ID`.
const AUDIO_TRACK: u32 = 2;

/// What `sdtp` and `trun` say of a sample (14496-12 §8.6.4.3, §8.8.3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Dependency {
    key: bool,
    droppable: bool,
}

impl Dependency {
    /// Every packet of sound: decodable by itself; what needs it is not said.
    const SOUND: Self = Self {
        key: true,
        droppable: false,
    };

    /// `sdtp`'s byte: `is_leading` 0 (unknown), `sample_depends_on`,
    /// `sample_is_depended_on`, `sample_has_redundancy` 0 (unknown). A packet
    /// not marked droppable may only be one its caller knows nothing about,
    /// so what depends on it stays unknown.
    fn byte(self) -> u8 {
        const YES: u8 = 1;
        const NO: u8 = 2;
        let depends_on = if self.key { NO } else { YES };
        let depended_on = if self.droppable { NO } else { 0 };
        (depends_on << 4) | (depended_on << 2)
    }

    /// `sample_flags`: the same fields and `sample_is_non_sync_sample`.
    fn sample_flags(self) -> u32 {
        const NON_SYNC: u32 = 0x0001_0000;
        u32::from(self.byte()) << 20 | if self.key { 0 } else { NON_SYNC }
    }
}
