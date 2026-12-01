//! Pixel helpers of the block coder: block windows and views, copies in and
//! out of blocks, chroma transfers, and the distortion sums.

use super::{CHROMA, Coded, LUMA};
use crate::cfl;
use crate::cfl::CflBlock;
use crate::intra_modes::Cfl;
use nc_common::{Picture, PlaneIndex, PlaneView, PlaneViewMut};
use nc_dsp::{BlockSize, Dsp};

/// Plane coordinates of a luma position.
pub(crate) fn plane_origin(plane: usize, (x, y): (usize, usize)) -> (usize, usize) {
    let shift = usize::from(plane != 0);
    (x >> shift, y >> shift)
}

/// Copy a `side`×`side` raster `samples` into `plane` of `picture` at `(x, y)`.
pub(crate) fn store(
    dsp: &Dsp,
    picture: &mut Picture,
    plane: PlaneIndex,
    (x, y): (usize, usize),
    side: usize,
    samples: &[u8],
) {
    let samples = PlaneView::new(samples, side, side, side).expect("a side x side raster");
    store_view(dsp, picture, plane, (x, y), samples);
}

/// Store an already reconstructed transform or block from its raster.
pub(super) fn store_view(
    dsp: &Dsp,
    picture: &mut Picture,
    plane: PlaneIndex,
    (x, y): (usize, usize),
    samples: PlaneView<'_>,
) {
    let mut view = picture.plane_mut(plane).view_mut();
    let mut dst = view
        .sub_view_mut(x, y, samples.width(), samples.height())
        .expect("stored blocks lie inside the plane");
    dsp.copy_plane(&samples, &mut dst);
}

/// Store every plane of a coded block.
pub(super) fn store_block(
    dsp: &Dsp,
    recon: &mut Picture,
    (x, y): (usize, usize),
    size: usize,
    coded: &Coded,
) {
    for (plane, index) in PlaneIndex::ALL.into_iter().enumerate() {
        let side = size >> usize::from(plane != 0);
        store(
            dsp,
            recon,
            index,
            plane_origin(plane, (x, y)),
            side,
            &coded.pixels[plane],
        );
    }
}

/// Copy a `tx`×`tx` raster into a block raster of side `side` at `offset`.
pub(crate) fn copy_into_block(
    dsp: &Dsp,
    block: &mut [u8],
    side: usize,
    (ox, oy): (usize, usize),
    tx: usize,
    samples: &[u8],
) {
    dsp.block_copies().copy_rect(
        samples,
        tx,
        &mut block[oy * side + ox..],
        side,
        (tx, samples.len() / tx),
        false,
    );
}

/// A square raster (`samples.len()` a square) as a view.
pub(super) fn square_view(samples: &[u8]) -> PlaneView<'_> {
    let side = samples.len().isqrt();
    PlaneView::new(samples, side, side, side).expect("a square raster")
}

/// [`square_view`], writable.
pub(super) fn square_view_mut(samples: &mut [u8]) -> PlaneViewMut<'_> {
    let side = samples.len().isqrt();
    PlaneViewMut::new(samples, side, side, side).expect("a square raster")
}

/// The `tx`×`tx` window at `offset` of a block raster of side `side`.
pub(super) fn block_window(
    block: &[u8],
    side: usize,
    (ox, oy): (usize, usize),
    tx: usize,
) -> PlaneView<'_> {
    PlaneView::new(&block[oy * side + ox..], side, tx, tx).expect("windows lie inside the block")
}

/// [`block_window`], writable.
pub(super) fn block_window_mut(
    block: &mut [u8],
    side: usize,
    (ox, oy): (usize, usize),
    tx: usize,
) -> PlaneViewMut<'_> {
    PlaneViewMut::new(&mut block[oy * side + ox..], side, tx, tx)
        .expect("windows lie inside the block")
}

/// Copy a `tx`×`tx` window at `offset` out of a block raster of side `side`.
pub(super) fn copy_from_block(
    dsp: &Dsp,
    block: &[u8],
    side: usize,
    (ox, oy): (usize, usize),
    tx: usize,
    out: &mut [u8],
) {
    let h = out.len() / tx;
    dsp.block_copies()
        .copy_rect(&block[oy * side + ox..], side, out, tx, (tx, h), false);
}

/// Squared error of a `side`×`side` raster against `plane` of `source` at `(x, y)`.
pub(super) fn sse(
    dsp: &Dsp,
    source: &Picture,
    plane: PlaneIndex,
    (x, y): (usize, usize),
    side: usize,
    samples: &[u8],
) -> u64 {
    let size = BlockSize::new(side, side).expect("square block sizes are kernel sizes");
    let source = source
        .plane(plane)
        .view()
        .sub_view(x, y, side, side)
        .expect("blocks lie inside the picture");
    let samples = PlaneView::new(samples, side, side, side).expect("square raster");
    u64::from(dsp.variance(size, &source, &samples).sse)
}

/// Squared error of the prediction alone (the skipped block), per plane.
pub(super) fn prediction_distortion(
    dsp: &Dsp,
    source: &Picture,
    (x, y): (usize, usize),
    size: usize,
    prediction: &[Vec<u8>; 3],
    known_luma_sse: Option<u64>,
) -> [u64; 3] {
    std::array::from_fn(|plane| {
        if plane == LUMA
            && let Some(sse) = known_luma_sse
        {
            return sse;
        }
        sse(
            dsp,
            source,
            PlaneIndex::ALL[plane],
            plane_origin(plane, (x, y)),
            size >> usize::from(plane != 0),
            &prediction[plane],
        )
    })
}

/// The squared error of the implicit chroma-from-luma prediction of
/// `block` (chroma origin and side) over both planes, leaving the
/// prediction in `prediction`.
pub(super) fn cfl_prediction_error(
    dsp: &Dsp,
    block: &CflBlock,
    source: &Picture,
    (origin, side): ((usize, usize), usize),
    prediction: &mut [[u8; cfl::MAX_SIDE * cfl::MAX_SIDE]; 2],
) -> u64 {
    let [u, v] = prediction;
    block.predict(Cfl::Implicit, [&mut u[..], &mut v[..]]);
    prediction
        .iter()
        .zip(CHROMA)
        .map(|(samples, plane)| {
            sse(
                dsp,
                source,
                PlaneIndex::ALL[plane],
                origin,
                side,
                &samples[..side * side],
            )
        })
        .sum()
}

/// Copy the chroma levels of `chroma` into `coded`: all that pricing a
/// trial coding reads.
pub(super) fn copy_chroma_levels(coded: &mut Coded, chroma: &Coded) {
    for plane in CHROMA {
        coded.levels[plane].clone_from(&chroma.levels[plane]);
        coded.stats[plane].clone_from(&chroma.stats[plane]);
    }
}

/// Give the chosen coding the reconstructed chroma samples.
pub(super) fn transfer_chroma_pixels(coded: &mut Coded, chroma: &mut Coded) {
    for plane in CHROMA {
        std::mem::swap(&mut coded.pixels[plane], &mut chroma.pixels[plane]);
    }
}

/// Give the chosen layout its chroma scratch. If the trial only estimated
/// distortion, final coding reconstructs the chroma after the skip decision.
pub(super) fn transfer_chroma_reconstruction(coded: &mut Coded, chroma: &mut Coded) {
    transfer_chroma_pixels(coded, chroma);
    for plane in CHROMA {
        std::mem::swap(&mut coded.forward[plane], &mut chroma.forward[plane]);
        std::mem::swap(
            &mut coded.coefficients[plane],
            &mut chroma.coefficients[plane],
        );
        coded.estimated[plane] = chroma.estimated[plane].take();
    }
}
