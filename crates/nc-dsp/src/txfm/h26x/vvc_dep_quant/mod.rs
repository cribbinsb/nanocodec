//! H.266 dependent quantisation's level search (§7.3.11.11 `QState`,
//! §8.7.3): the four-state trellis over a transform block's reverse scan
//! that picks the levels of the two interleaved scalar quantisers, priced
//! by the block's context-coded bins. The codec builds the block's scan
//! description ([`VvcDqPosition`], fixed by its shape and channel) and its
//! bin prices ([`VvcDqRates`], from its context states); the kernel is the
//! search.
//!
//! The design is `VVenC`'s `DepQuant` (BSD-3-Clause-Clear,
//! `THIRD_PARTY.md`), reimplemented:
//! - costs are integers: bits in 1/2^15 ([`VVC_DQ_BIT`]) plus the
//!   distortion change of each level against zero, already divided by λ;
//! - each path ("state") carries its current coefficient group's levels and,
//!   per position of the group, its context template packed in two bytes;
//!   a decided level adds itself to the (at most five) positions of the
//!   group whose templates read it, so reading a template is one load;
//! - the levels of finished groups live in per-path buffers of whole
//!   blocks, two generations of four, of which a group boundary copies only
//!   the span later templates read ([`VvcDqPosition::reach`]);
//! - one pre-quantisation per position gives both quantisers' two
//!   candidates (and, near zero, only their level 1) beside zero;
//! - every group end weighs skipping the whole group (`sb_coded_flag` 0)
//!   against coding it, and a start pseudo-path makes any position the
//!   block's last.
//!
//! The scalar kernel here is the reference of the SIMD ones, which keep the
//! four paths in lanes.

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
mod avx2;
mod lanes;
#[cfg(target_arch = "aarch64")]
#[allow(unsafe_code)]
mod neon;
mod scalar;
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[allow(unsafe_code)]
mod simd128;

pub use scalar::vvc_dep_quant_scalar;

/// One bit in the costs' fixed point.
pub const VVC_DQ_BIT: i32 = 1 << 15;
/// Positions of one coefficient group.
pub const VVC_DQ_GROUP: usize = 16;
/// Positions of the largest coded region (32x32).
pub const VVC_DQ_MAX_POSITIONS: usize = 1024;
/// Groups of the largest coded region.
pub const VVC_DQ_MAX_GROUPS: usize = VVC_DQ_MAX_POSITIONS / VVC_DQ_GROUP;
/// `sig_coeff_flag` contexts of one set (luma's twelve; chroma uses eight).
pub const VVC_DQ_SIG_CONTEXTS: usize = 12;
/// Greater-than-one / parity / greater-than-three contexts (luma's 21).
pub const VVC_DQ_LEVEL_CONTEXTS: usize = 21;
/// Remainders priced by table; larger ones by [`vvc_dq_remainder_bits`].
pub const VVC_DQ_RICE_VALUES: usize = 32;

/// Where a scan position sits in its coefficient group, as the search
/// prices it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VvcDqKind {
    /// Inside a group (and every position of the first group).
    #[default]
    Inside,
    /// The first position the reverse scan visits in a group that codes
    /// `sb_coded_flag` (not the first group, not the block's final one):
    /// a path continuing into it pays the flag.
    GroupStart,
    /// The last position visited in such a group: the whole group may be
    /// skipped instead, and a coded group whose other levels are all zero
    /// infers this one's significance.
    GroupEnd,
}

/// One scan position of a block shape (its coded region), in scan order.
#[derive(Debug, Clone, Copy, Default)]
pub struct VvcDqPosition {
    /// Raster position in the coded region.
    pub raster: u16,
    /// Column (the last-position prices).
    pub x: u8,
    /// Row (the last-position prices).
    pub y: u8,
    /// Index within its group.
    pub inside: u8,
    /// The next (lower) position's index within its group.
    pub next_inside: u8,
    /// How the search prices this position's group syntax.
    pub kind: VvcDqKind,
    /// The group's raster index in the group grid.
    pub group: u8,
    /// At a group's last visited position (index 0 in it): the next group's
    /// right and lower neighbours in the group grid (their coded flags
    /// select its `sb_coded_flag` context); `u8::MAX`: none.
    pub next_group_right: u8,
    /// As `next_group_right`, the lower neighbour.
    pub next_group_below: u8,
    /// The next (lower) position's `sig_coeff_flag` and level context
    /// offsets (§9.3.4.2.8, by its anti-diagonal; the level offset includes
    /// the context's base 1).
    pub next_sig_offset: u8,
    /// As `next_sig_offset`, the level contexts'.
    pub next_level_offset: u8,
    /// Positions of this group (indices within it) whose templates read
    /// this position.
    pub dependents: [u8; 5],
    /// How many of `dependents` there are.
    pub dependent_count: u8,
    /// This position's template neighbours in later-coded groups: their
    /// scan indices less its group's first.
    pub outside: [u16; 5],
    /// How many of `outside` there are.
    pub outside_count: u8,
    /// How far past this position (in scan indices) any position at or
    /// before it reads: the span a group boundary keeps.
    pub reach: u16,
}

/// One block's bin prices in 1/2^15 bits, from its context states (the
/// search does not adapt them within the block).
#[derive(Debug, Clone)]
pub struct VvcDqRates {
    /// `sig_coeff_flag` by set (quantiser states 0 and 1, 2, 3), context
    /// and value.
    pub sig: [[[i32; 2]; VVC_DQ_SIG_CONTEXTS]; 3],
    /// First-pass bits of a level by context: 0 (none), then levels 1, 2,
    /// 3, and four or more even and odd (greater-than-one, parity,
    /// greater-than-three), the sign included.
    pub level: [[i32; 6]; VVC_DQ_LEVEL_CONTEXTS],
    /// `sb_coded_flag` by context and value.
    pub group: [[i32; 2]; 2],
    /// Last-position bits by column (`last_sig_coeff_x_*`).
    pub last_x: [i32; 32],
    /// Last-position bits by row (`last_sig_coeff_y_*`).
    pub last_y: [i32; 32],
    /// `abs_remainder` / `dec_abs_level` bits by Rice parameter and value.
    pub rice: [[i32; VVC_DQ_RICE_VALUES]; 4],
}

/// One block's search inputs besides its rates.
#[derive(Debug, Clone, Copy)]
pub struct VvcDqBlock<'a> {
    /// The coded region's scan, in scan order.
    pub positions: &'a [VvcDqPosition],
    /// Each position's coefficient magnitude in steps of the dependent
    /// quantiser (QP + 1), raster order.
    pub magnitudes: &'a [f32],
    /// The first (highest) scan index searched: the last whose magnitude
    /// could code a level.
    pub first: usize,
    /// Distortion of one step of error, squared, over λ, in bit units
    /// ([`VVC_DQ_BIT`]).
    pub distortion_scale: f32,
    /// Context-coded bins the block may spend (`remBinsPass1`).
    pub budget: i16,
    /// Groups in the coded region.
    pub groups: usize,
    /// The largest level (its reconstruction index must fit `CoeffMax`).
    pub max_level: u16,
}

/// The search's working memory, kept between blocks.
#[derive(Debug, Clone)]
pub struct VvcDqScratch {
    pub(crate) trellis: Vec<[Step; 8]>,
    pub(crate) buffers: Vec<[u8; VVC_DQ_MAX_POSITIONS + VVC_DQ_MAX_GROUPS]>,
    pub(crate) lanes: [lanes::Lanes; 3],
}

impl Default for VvcDqScratch {
    fn default() -> Self {
        Self {
            trellis: vec![[Step::SKIP_CHAIN[0]; 8]; VVC_DQ_MAX_POSITIONS]
                .into_iter()
                .map(|mut row| {
                    row[4..].copy_from_slice(&Step::SKIP_CHAIN);
                    row
                })
                .collect(),
            buffers: vec![[0; VVC_DQ_MAX_POSITIONS + VVC_DQ_MAX_GROUPS]; 8],
            lanes: [lanes::Lanes::DEAD; 3],
        }
    }
}

/// Compact trellis entry stored per position and state: only the level and
/// predecessor are read during backtracking (4 bytes, no padding).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub(crate) struct Step {
    pub(crate) level: u16,
    pub(crate) from: i8,
    _pad: u8,
}

impl Step {
    #[allow(
        clippy::inline_always,
        reason = "pack trellis entries inline in the inner loop"
    )]
    #[inline(always)]
    pub(crate) const fn new(level: u16, from: i8) -> Self {
        Self {
            level,
            from,
            _pad: 0,
        }
    }

    /// The entries a skipped group's positions read when tracing back: level
    /// zero, the same path's skip chain.
    pub(crate) const SKIP_CHAIN: [Self; 4] =
        [Self::skip(0), Self::skip(1), Self::skip(2), Self::skip(3)];

    const fn skip(path: i8) -> Self {
        Self::new(0, SKIP + path)
    }
}

/// The cheapest step into a path at one position: its cost, its level and
/// where it came from (a path 0-3, the start `START`, a skipped group
/// `SKIP + path`, or none).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Decision {
    pub(crate) cost: i64,
    pub(crate) level: u16,
    pub(crate) from: i8,
}

impl Decision {
    pub(crate) const NONE: Self = Self {
        cost: i64::MAX >> 2,
        level: 0,
        from: NONE,
    };

    #[allow(
        clippy::inline_always,
        reason = "pack trellis entries inline in the inner loop"
    )]
    #[inline(always)]
    pub(crate) const fn step(self) -> Step {
        Step::new(self.level, self.from)
    }
}

/// [`Decision::from`] of no step.
pub(crate) const NONE: i8 = -2;
/// [`Decision::from`] of a path that starts here (the block's last level).
pub(crate) const START: i8 = -1;
/// [`Decision::from`] of a path that skipped this group: `SKIP + path`.
pub(crate) const SKIP: i8 = 4;

/// Bits of `abs_remainder` / `dec_abs_level` value `value` with Rice
/// parameter `rice` (§9.3.3.11: prefix of at most five, then the
/// exponential escape with a 15-bit suffix at most), in 1/2^15 bits.
#[must_use]
pub fn vvc_dq_remainder_bits(value: u32, rice: u32) -> i32 {
    const CUTOFF: u32 = 5;
    const MAX_PREFIX: u32 = 12;
    let quotient = value >> rice;
    let bits = if quotient < CUTOFF {
        quotient + 1 + rice
    } else {
        let escape = (quotient - CUTOFF + 1).ilog2().min(MAX_PREFIX);
        let prefix_bins = CUTOFF + escape + u32::from(escape < MAX_PREFIX);
        let suffix_bits = if escape == MAX_PREFIX {
            15
        } else {
            escape + rice
        };
        prefix_bins + suffix_bits
    };
    bits as i32 * VVC_DQ_BIT
}

/// One ISA's search ([`crate::Dsp::vvc_dep_quant`]). `unsafe`: it may run
/// its ISA's instructions, so only a table built for a supported ISA calls
/// it.
pub(crate) type DepQuantFn = unsafe fn(
    block: &VvcDqBlock<'_>,
    rates: &VvcDqRates,
    scratch: &mut VvcDqScratch,
    levels: &mut [u16],
) -> Option<i64>;

/// The scalar reference as a [`DepQuantFn`].
fn scalar_kernel(
    block: &VvcDqBlock<'_>,
    rates: &VvcDqRates,
    scratch: &mut VvcDqScratch,
    levels: &mut [u16],
) -> Option<i64> {
    vvc_dep_quant_scalar(block, rates, scratch, levels)
}

/// The search of `isa`: the paths in lanes with its byte shuffle, or the
/// scalar reference.
pub(crate) fn kernel(isa: crate::Isa) -> DepQuantFn {
    match isa {
        #[cfg(target_arch = "x86_64")]
        crate::Isa::Avx2 | crate::Isa::Avx512 => avx2::search,
        #[cfg(target_arch = "aarch64")]
        crate::Isa::Neon => neon::search,
        #[cfg(all(target_arch = "aarch64", target_os = "linux"))]
        crate::Isa::Sve2 => neon::search,
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        crate::Isa::Simd128 => simd128::search,
        _ => scalar_kernel,
    }
}

/// The lanes search with the portable shuffle: the checkasm reference of
/// the ISA shuffles' search (it must match the scalar search too).
#[must_use]
pub fn vvc_dep_quant_lanes(
    block: &VvcDqBlock<'_>,
    rates: &VvcDqRates,
    scratch: &mut VvcDqScratch,
    levels: &mut [u16],
) -> Option<i64> {
    lanes::search::<lanes::Portable>(block, rates, scratch, levels)
}
