//! Bit-exactness checks of every kernel of an ISA against the scalar reference.

use nc_common::{PlaneView, PlaneViewMut};
use nc_dsp::{BlockSize, Dsp, Isa};

use crate::rng::Rng;

/// Largest extra stride beyond the block width; odd so strides are often odd.
const MAX_EXTRA_STRIDE: usize = 67;
/// Largest offset of a block from the start of its buffer, so starts are
/// usually unaligned.
const MAX_START_OFFSET: usize = 31;

/// How a test block's samples are chosen.
#[derive(Debug, Clone, Copy)]
enum Pattern {
    /// Independent random source and reference.
    Random,
    /// Reference = source plus small noise: the typical motion-search case.
    NearMatch,
    /// Both all zero.
    AllZero,
    /// Both all 255.
    AllMax,
    /// Source 255, reference 0: the largest possible differences.
    MaxDifference,
    /// Alternating 0/255 checkerboards in opposite phase: the largest
    /// high-frequency Hadamard coefficients.
    Checkerboard,
}

const PATTERNS: [Pattern; 6] = [
    Pattern::Random,
    Pattern::NearMatch,
    Pattern::AllZero,
    Pattern::AllMax,
    Pattern::MaxDifference,
    Pattern::Checkerboard,
];

/// Result of checking one ISA.
#[derive(Debug)]
pub struct CheckReport {
    /// The ISA checked.
    pub isa: Isa,
    /// Number of kernel calls compared against scalar.
    pub cases: usize,
    /// One line per mismatch.
    pub failures: Vec<String>,
}

impl CheckReport {
    /// True when no kernel disagreed with the reference.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.failures.is_empty()
    }
}

/// Compare every kernel of `isa` with scalar. `iterations` random rounds
/// run per block size and pattern. `None` if the ISA cannot run here.
#[must_use]
pub fn check(isa: Isa, seed: u64, iterations: usize) -> Option<CheckReport> {
    let candidate = Dsp::with_isa(isa)?;
    let reference = Dsp::with_isa(Isa::Scalar).expect("scalar is always available");
    let mut rng = Rng::new(seed);
    let mut report = CheckReport {
        isa,
        cases: 0,
        failures: Vec::new(),
    };
    for size in BlockSize::all() {
        for pattern in PATTERNS {
            for _ in 0..iterations {
                check_case(&candidate, &reference, size, pattern, &mut rng, &mut report);
            }
        }
    }
    for pattern in PATTERNS {
        for _ in 0..iterations {
            check_moments(&candidate, &reference, pattern, &mut rng, &mut report);
            check_downscale(&candidate, &reference, pattern, &mut rng, &mut report);
        }
    }
    Some(report)
}

fn check_case(
    candidate: &Dsp,
    reference: &Dsp,
    size: BlockSize,
    pattern: Pattern,
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    let (w, h) = (size.width(), size.height());
    let src = TestBlock::new(w, h, 1, rng);
    let rf = TestBlock::new(w, h, 4, rng);
    let (src_data, ref_data) = fill(pattern, &src, &rf, rng);
    let src_view = src.view(&src_data, 0);
    let ref_views: [PlaneView<'_>; 4] = [0, 1, 2, 3].map(|i| rf.view(&ref_data, i));

    let mut compare = |kernel: &str, got: &[u32], want: &[u32]| {
        report.cases += 1;
        if got != want {
            report.failures.push(format!(
                "{} {kernel} {w}x{h} {pattern:?} src_stride={} ref_stride={}: got {got:?}, want {want:?}",
                candidate.isa(),
                src.stride,
                rf.stride
            ));
        }
    };

    compare(
        "sad",
        &[candidate.sad(size, &src_view, &ref_views[0])],
        &[reference.sad(size, &src_view, &ref_views[0])],
    );
    compare(
        "satd",
        &[candidate.satd(size, &src_view, &ref_views[0])],
        &[reference.satd(size, &src_view, &ref_views[0])],
    );
    compare(
        "sad_x4",
        &candidate.sad_x4(size, &src_view, &ref_views),
        &reference.sad_x4(size, &src_view, &ref_views),
    );
    if (w, h) == (16, 16) {
        compare(
            "sad_x4_quarters",
            candidate
                .sad_x4_quarters_16x16(&src_view, &ref_views)
                .as_flattened(),
            reference
                .sad_x4_quarters_16x16(&src_view, &ref_views)
                .as_flattened(),
        );
    }
}

/// Largest downscale output width tried: covers several full SIMD iterations
/// plus every tail length.
const MAX_DOWNSCALE_WIDTH: usize = 100;
/// Largest downscale output height tried.
const MAX_DOWNSCALE_HEIGHT: usize = 6;

fn check_moments(
    candidate: &Dsp,
    reference: &Dsp,
    pattern: Pattern,
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    let block = TestBlock::new(8, 8, 1, rng);
    let other = TestBlock::new(8, 8, 1, rng);
    let (data, _) = fill(pattern, &block, &other, rng);
    let view = block.view(&data, 0);
    let (got, want) = (candidate.moments_8x8(&view), reference.moments_8x8(&view));
    report.cases += 1;
    if got != want {
        report.failures.push(format!(
            "{} moments_8x8 {pattern:?} stride={}: got {got:?}, want {want:?}",
            candidate.isa(),
            block.stride
        ));
    }
}

fn check_downscale(
    candidate: &Dsp,
    reference: &Dsp,
    pattern: Pattern,
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    let w = 1 + rng.below(MAX_DOWNSCALE_WIDTH);
    let h = 1 + rng.below(MAX_DOWNSCALE_HEIGHT);
    let src = TestBlock::new(2 * w, 2 * h, 1, rng);
    let other = TestBlock::new(2 * w, 2 * h, 1, rng);
    let (src_data, _) = fill(pattern, &src, &other, rng);
    let src_view = src.view(&src_data, 0);
    let dst_stride = w + rng.below(MAX_EXTRA_STRIDE + 1);
    // Exactly long enough: a write past the last output leaves the buffer.
    let dst_len = (h - 1) * dst_stride + w;
    let run = |dsp: &Dsp| {
        let mut out = vec![0xA5u8; dst_len];
        let mut view = PlaneViewMut::new(&mut out, dst_stride, w, h).expect("buffer fits");
        dsp.downscale_2x(&src_view, &mut view);
        out
    };
    let (got, want) = (run(candidate), run(reference));
    report.cases += 1;
    if got != want {
        report.failures.push(format!(
            "{} downscale_2x {w}x{h} {pattern:?} src_stride={} dst_stride={dst_stride}: outputs differ",
            candidate.isa(),
            src.stride
        ));
    }
}

/// Geometry of a test buffer holding `count` blocks side by side, laid out
/// so the buffer ends exactly at the last block's last sample (any
/// over-read leaves the allocation).
struct TestBlock {
    width: usize,
    height: usize,
    stride: usize,
    start: usize,
    count: usize,
}

impl TestBlock {
    fn new(width: usize, height: usize, count: usize, rng: &mut Rng) -> Self {
        let stride = count * width + rng.below(MAX_EXTRA_STRIDE + 1);
        Self {
            width,
            height,
            stride,
            start: rng.below(MAX_START_OFFSET + 1),
            count,
        }
    }

    fn len(&self) -> usize {
        self.start + (self.height - 1) * self.stride + self.count * self.width
    }

    fn view<'a>(&self, data: &'a [u8], index: usize) -> PlaneView<'a> {
        let offset = self.start + index * self.width;
        PlaneView::new(&data[offset..], self.stride, self.width, self.height)
            .expect("test buffer covers every block")
    }
}

fn fill(pattern: Pattern, src: &TestBlock, rf: &TestBlock, rng: &mut Rng) -> (Vec<u8>, Vec<u8>) {
    let mut s = vec![0u8; src.len()];
    let mut r = vec![0u8; rf.len()];
    match pattern {
        Pattern::Random => {
            rng.fill(&mut s);
            rng.fill(&mut r);
        }
        Pattern::NearMatch => {
            rng.fill(&mut s);
            for (i, v) in r.iter_mut().enumerate() {
                let base = s[i % s.len()];
                let noise = rng.below(9) as i16 - 4;
                *v = (i16::from(base) + noise).clamp(0, 255) as u8;
            }
        }
        Pattern::AllZero => {}
        Pattern::AllMax => {
            s.fill(255);
            r.fill(255);
        }
        Pattern::MaxDifference => s.fill(255),
        Pattern::Checkerboard => {
            checkerboard(&mut s, src.stride, 0);
            checkerboard(&mut r, rf.stride, 1);
        }
    }
    (s, r)
}

fn checkerboard(buf: &mut [u8], stride: usize, phase: usize) {
    for (i, v) in buf.iter_mut().enumerate() {
        let (x, y) = (i % stride, i / stride);
        *v = if (x + y + phase).is_multiple_of(2) {
            255
        } else {
            0
        };
    }
}
