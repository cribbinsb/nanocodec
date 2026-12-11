//! A whole picture the caller owns, read in place as an analysis input: the
//! tools, the tests and `SourceChain` (feature `source-chain`), whose
//! frames are pictures rather than a camera's planes.
//!
//! The [`Analyzer`](crate::Analyzer) keeps no input: every pass reads the
//! frame through a [`SourceFetch`]. This builds that fetch over a picture,
//! at the analysis size (whole superblocks, the overhang past the picture
//! edge-replicated by the fetch), exactly as the encoder builds it over a
//! caller's frame.

use nc_common::{
    Picture, PlaneView, PlaneViewMut, RawFrame, SourceBuffers, SourceFetch, SourcePadding,
};
use nc_dsp::Dsp;

use crate::analyzer::{Analyzer, FrameAnalysis, ReferencePictures, StageTimer};
use crate::link::FrameLink;
use crate::motion::SB;

/// Run `read` on a fetch of `picture`, read in place.
pub fn with_picture_input<T>(
    dsp: &Dsp,
    picture: &Picture,
    read: impl FnOnce(&mut SourceFetch<'_>) -> T,
) -> T {
    let analysed = (
        picture.width().next_multiple_of(SB),
        picture.height().next_multiple_of(SB),
    );
    let mut buffers = SourceBuffers::new();
    // A picture is planar: the split is part of the fetch's interface only.
    let deinterleave = |uv: &PlaneView<'_>, u: &mut PlaneViewMut<'_>, v: &mut PlaneViewMut<'_>| {
        dsp.deinterleave_uv(uv, u, v);
    };
    let padding = SourcePadding::luma_only((picture.width(), picture.height()));
    let mut frame = buffers.frame(RawFrame::from_picture(picture), padding, &deinterleave);
    read(&mut frame.fetch(analysed))
}

/// Analyse `picture`, a new input, against the reference `link` names
/// ([`Analyzer::analyze_source_against`]).
pub fn analyze_picture<'a>(
    analyzer: &'a mut Analyzer,
    picture: &Picture,
    link: FrameLink,
    refs: &ReferencePictures<'_>,
    timer: &mut impl StageTimer,
) -> &'a FrameAnalysis {
    analyzer.begin_input();
    with_picture_input(&Dsp::new(), picture, |cur| {
        analyzer.analyze_source_against(cur, link, refs, timer);
    });
    analyzer.analysis().expect("the frame was just analysed")
}

/// Pre-analyse `picture`, a new input, against the reference `link` names
/// ([`Analyzer::pre_analyze_source_against`]).
pub fn pre_analyze_picture(
    analyzer: &mut Analyzer,
    picture: &Picture,
    link: FrameLink,
    refs: &ReferencePictures<'_>,
    timer: &mut impl StageTimer,
) {
    analyzer.begin_input();
    with_picture_input(&Dsp::new(), picture, |cur| {
        analyzer.pre_analyze_source_against(cur, link, refs, timer);
    });
}
