//! What a decoder may take from a stream it does not trust: the caller's
//! [`DecodeLimits`], and the [`Allowance`] by which every decoder keeps to them
//! before it allocates.
//!
//! Memory is counted where it is held: a decoded picture carries a [`Charge`]
//! on its decoder's [`MemoryAccount`] until its buffer is freed, whoever holds it
//! by then (the decoder's references, its spare buffers, or the caller with an
//! output picture). A decoder's per-block state, whose size follows the
//! picture's, is charged as one sum by [`Allowance::admit`];
//! [`crate::PictureRecycler`] then refuses the picture that would pass the
//! limit.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::decode::{DecodeError, Result};

/// Luma samples of the unit [`FrameNeeds`] counts per-block state by: a 16x16
/// block.
const BLOCK_SAMPLES: u64 = 256;

/// Limits on what a decoder accepts and holds, the same in every codec. A stream
/// beyond one fails with [`DecodeError::LimitExceeded`] before anything is
/// allocated for it. `None`, the default of each, leaves the codec's own bounds:
/// pictures of its largest level, and as many frames as its syntax allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DecodeLimits {
    /// Most luma samples of a coded picture (width times height). Without it,
    /// H.264, HEVC, AV1 and VP9 keep to those of level 6.x (about 35.7 million),
    /// VVC to sides of 16,888 and AV2 to what its syntax allows. A limit above
    /// that admits larger pictures in AV1 only.
    pub picture_samples: Option<u64>,
    /// Most bytes held at once for pictures and per-block state, output pictures
    /// the caller has not let go of included. Fixed tables (below 8 MB) and the
    /// packet's own size come on top.
    pub memory: Option<u64>,
    /// Most earlier frames held, for reference or until their turn to be shown,
    /// while another is decoded.
    pub kept_frames: Option<usize>,
}

/// What a decoder needs for a picture it is about to start.
#[derive(Debug, Clone, Copy)]
pub struct FrameNeeds {
    /// Coded width and height in luma samples.
    pub size: (usize, usize),
    /// The most luma samples the decoder takes when no limit is set.
    pub default_samples: u64,
    /// Earlier frames held.
    pub kept_frames: usize,
    /// Most bytes of state per 16x16 luma block of the picture being decoded.
    pub working_bytes: usize,
    /// Most bytes of state per 16x16 luma block of each frame, kept ones
    /// included (motion fields, segment maps).
    pub frame_bytes: usize,
}

/// A decoder's account against its [`DecodeLimits`].
#[derive(Debug, Default)]
pub struct Allowance {
    limits: DecodeLimits,
    memory: MemoryAccount,
    /// The per-block state of the picture last admitted.
    state: Option<Charge>,
}

impl Allowance {
    /// The limits in force.
    #[must_use]
    pub fn limits(&self) -> DecodeLimits {
        self.limits
    }

    /// Put `limits` in force for what follows; what is held stays counted.
    pub fn set_limits(&mut self, limits: DecodeLimits) {
        self.limits = limits;
        self.memory.set_most(limits.memory);
    }

    /// The account the decoder's picture pools charge.
    #[must_use]
    pub fn memory(&self) -> &MemoryAccount {
        &self.memory
    }

    /// The luma samples of a picture of `size`, if it keeps to the size limit,
    /// or without one to `default_samples`.
    ///
    /// # Errors
    /// [`DecodeError::LimitExceeded`].
    pub fn check_size(&self, size: (usize, usize), default_samples: u64) -> Result<u64> {
        let samples = (size.0 as u64).saturating_mul(size.1 as u64);
        if samples > self.limits.picture_samples.unwrap_or(default_samples) {
            return Err(DecodeError::LimitExceeded("picture size"));
        }
        Ok(samples)
    }

    /// Admit the picture `needs` describes, if it keeps to the size and frame
    /// limits, and charge its per-block state in place of the last picture's.
    /// Whether the memory limit has room for both that state and the picture is
    /// known when its buffer is taken, which must come next.
    ///
    /// # Errors
    /// [`DecodeError::LimitExceeded`] naming the limit.
    pub fn admit(&mut self, needs: &FrameNeeds) -> Result<()> {
        let samples = self.check_size(needs.size, needs.default_samples)?;
        if let Some(most) = self.limits.kept_frames
            && needs.kept_frames > most
        {
            return Err(DecodeError::LimitExceeded("kept frames"));
        }
        let frames = needs.kept_frames as u64 + 1;
        let per_block = needs.working_bytes as u64 + frames * needs.frame_bytes as u64;
        self.state = None;
        self.state = Some(
            self.memory
                .charge(samples.div_ceil(BLOCK_SAMPLES).saturating_mul(per_block)),
        );
        Ok(())
    }
}

/// The bytes a decoder holds and the most it may. Clones are the same account.
#[derive(Debug, Clone)]
pub struct MemoryAccount(Arc<Balance>);

#[derive(Debug)]
struct Balance {
    held: AtomicU64,
    /// `u64::MAX`: no limit.
    most: AtomicU64,
}

impl Default for MemoryAccount {
    fn default() -> Self {
        Self(Arc::new(Balance {
            held: AtomicU64::new(0),
            most: AtomicU64::new(u64::MAX),
        }))
    }
}

impl MemoryAccount {
    fn set_most(&self, most: Option<u64>) {
        self.0
            .most
            .store(most.unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    /// Whether `bytes` more keep to the limit.
    #[must_use]
    pub fn has_room(&self, bytes: usize) -> bool {
        self.held().saturating_add(bytes as u64) <= self.0.most.load(Ordering::Relaxed)
    }

    /// Bytes charged now.
    #[must_use]
    pub fn held(&self) -> u64 {
        self.0.held.load(Ordering::Relaxed)
    }

    /// Count `bytes` until the result is dropped, whether there is room or not.
    #[must_use]
    pub fn charge(&self, bytes: u64) -> Charge {
        self.0.held.fetch_add(bytes, Ordering::Relaxed);
        Charge {
            account: self.clone(),
            bytes,
        }
    }
}

/// Bytes counted in a [`MemoryAccount`] until this is dropped. A clone counts
/// them again, as the buffer it stands for is copied.
#[derive(Debug)]
pub struct Charge {
    account: MemoryAccount,
    bytes: u64,
}

impl Clone for Charge {
    fn clone(&self) -> Self {
        self.account.charge(self.bytes)
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        self.account.0.held.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 64x64 picture (16 blocks) with two frames kept.
    const NEEDS: FrameNeeds = FrameNeeds {
        size: (64, 64),
        default_samples: 4096,
        kept_frames: 2,
        working_bytes: 10,
        frame_bytes: 5,
    };
    /// Its per-block state: 16 x (10 + 3 x 5).
    const STATE: u64 = 400;

    fn allowance(picture_samples: u64, memory: u64, kept_frames: usize) -> Allowance {
        let mut allowance = Allowance::default();
        allowance.set_limits(DecodeLimits {
            picture_samples: Some(picture_samples),
            memory: Some(memory),
            kept_frames: Some(kept_frames),
        });
        allowance
    }

    #[test]
    fn size_and_frames_are_admitted_up_to_their_limits() {
        assert_eq!(allowance(4096, STATE, 2).admit(&NEEDS), Ok(()));
        assert_eq!(
            allowance(4095, STATE, 2).admit(&NEEDS),
            Err(DecodeError::LimitExceeded("picture size"))
        );
        assert_eq!(
            allowance(4096, STATE, 1).admit(&NEEDS),
            Err(DecodeError::LimitExceeded("kept frames"))
        );
    }

    #[test]
    fn the_codec_bounds_the_size_without_a_limit() {
        let larger = FrameNeeds {
            size: (65, 64),
            ..NEEDS
        };
        assert!(Allowance::default().admit(&larger).is_err());
        assert!(Allowance::default().admit(&NEEDS).is_ok());
    }

    /// Worst-case state never refuses a picture the caller set no limit for.
    #[test]
    fn without_a_limit_memory_never_runs_out() {
        let mut allowance = Allowance::default();
        let largest = FrameNeeds {
            size: (65_536, 65_536),
            default_samples: u64::MAX,
            kept_frames: 16,
            working_bytes: 1 << 20,
            frame_bytes: 1 << 20,
        };
        allowance.admit(&largest).unwrap();
        assert!(allowance.memory().has_room(usize::MAX));
        let mut limited = allowance;
        limited.set_limits(DecodeLimits {
            memory: Some(1 << 40),
            ..DecodeLimits::default()
        });
        assert!(!limited.memory().has_room(1));
    }

    #[test]
    fn a_picture_replaces_the_state_of_the_last() {
        let mut allowance = allowance(4096, STATE + 1, 2);
        allowance.admit(&NEEDS).unwrap();
        allowance.admit(&NEEDS).unwrap();
        assert_eq!(allowance.memory().held(), STATE);
        assert!(allowance.memory().has_room(1) && !allowance.memory().has_room(2));
    }

    #[test]
    fn a_charge_counts_until_dropped() {
        let account = MemoryAccount::default();
        let first = account.clone().charge(60);
        let copy = first.clone();
        assert_eq!(account.held(), 120);
        drop((first, copy));
        assert_eq!(account.held(), 0);
    }
}
