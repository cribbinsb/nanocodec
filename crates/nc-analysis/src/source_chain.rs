//! Analysis of a sequence of pictures with no encoder behind it: the tools
//! (`examples/`) and the tests. Compiled only with the `source-chain`
//! feature, which no encoder build enables: it keeps full-resolution
//! copies of its pictures, which an encoder must never do (its start-up
//! look-ahead measures on levels instead, `analyzer/startup_profile.rs`).
//!
//! The [`Analyzer`] matches every frame against the encoder's
//! reconstruction in its reference slot. Here there is none, so each
//! picture stands for its own reconstruction: a [`SourceChain`] plays the
//! encoder's reference pool, keeping a bordered copy of the picture in each
//! slot it refreshes, and drives the analyzer exactly as the encoder does
//! (`analyze_source_against`, then `reconstruction_refreshed`). It is not
//! a second analysis path: the analyzer cannot tell it from an encoder
//! that codes without loss.
//!
//! Why a type of its own (2026-12-03): the two existing holders of
//! reference pictures cannot serve. The analyzer's own ring of source
//! frames (`Analyzer::analyze(input)`) was the source-analysis path and is
//! deleted: keeping it for these callers would keep that path. The
//! encoder's `ReferencePool` lives in nc-encoder, which this crate cannot
//! depend on (dependencies run one way), and holds reconstructions a codec
//! backend wrote, while these callers code nothing. So the callers
//! without an encoder share this one driver instead
//! of each keeping its own slot pictures.

use nc_common::{Picture, PlaneIndex, Result};

use crate::analyzer::{Analyzer, FrameAnalysis, NO_REFERENCE_PICTURES, StageTimer};
use crate::link::{FrameLink, MAX_REFERENCE_SLOTS, SlotMask};
use crate::motion::SB;
use crate::picture_input::analyze_picture;

/// An [`Analyzer`] and the pictures standing for the reconstructions in
/// its reference slots (module docs).
#[derive(Debug)]
pub struct SourceChain {
    analyzer: Analyzer,
    /// The picture in each slot (`None` until a frame refreshes it).
    slots: [Option<Picture>; MAX_REFERENCE_SLOTS],
}

impl SourceChain {
    /// A chain driving `analyzer`, every slot empty.
    #[must_use]
    pub fn new(analyzer: Analyzer) -> Self {
        Self {
            analyzer,
            slots: [const { None }; MAX_REFERENCE_SLOTS],
        }
    }

    /// The analyzer, for its settings.
    pub fn analyzer_mut(&mut self) -> &mut Analyzer {
        &mut self.analyzer
    }

    /// Analyse `input` against the picture before it (a flat chain).
    ///
    /// # Errors
    ///
    /// If a reference picture cannot be allocated.
    pub fn analyze(&mut self, input: &Picture) -> Result<&FrameAnalysis> {
        self.analyze_timed(input, FrameLink::PREVIOUS, &mut crate::NoTimer)
    }

    /// Analyse `input` against the reference `link` names, then put it in
    /// the slots `link` refreshes.
    ///
    /// # Errors
    ///
    /// As [`SourceChain::analyze`].
    pub fn analyze_linked(&mut self, input: &Picture, link: FrameLink) -> Result<&FrameAnalysis> {
        self.analyze_timed(input, link, &mut crate::NoTimer)
    }

    /// [`SourceChain::analyze_linked`], reporting stage boundaries to
    /// `timer`.
    ///
    /// # Errors
    ///
    /// As [`SourceChain::analyze`].
    pub fn analyze_timed(
        &mut self,
        input: &Picture,
        link: FrameLink,
        timer: &mut impl StageTimer,
    ) -> Result<&FrameAnalysis> {
        let mut refs = NO_REFERENCE_PICTURES;
        for (picture, slot) in refs.iter_mut().zip(&self.slots) {
            *picture = slot.as_ref();
        }
        analyze_picture(&mut self.analyzer, input, link, &refs, timer);
        self.refresh(link.refresh, input)?;
        Ok(self
            .analyzer
            .analysis()
            .expect("the frame was just analysed"))
    }

    /// `input`, the frame just analysed, now also fills the slots in
    /// `refresh` (a scene cut coded as a key after its analysis).
    ///
    /// # Errors
    ///
    /// As [`SourceChain::analyze`].
    pub fn refresh(&mut self, refresh: SlotMask, input: &Picture) -> Result<()> {
        self.analyzer.reconstruction_refreshed(refresh);
        for (slot, held) in self.slots.iter_mut().enumerate() {
            if !refresh.contains(slot) {
                continue;
            }
            // A slot's picture is reused while the size stays.
            let fits = |p: &Picture| (p.width(), p.height()) == (input.width(), input.height());
            if !held.as_ref().is_some_and(fits) {
                *held = Some(Picture::new(input.width(), input.height(), SB)?);
            }
            let picture = held.as_mut().expect("just filled");
            for plane in PlaneIndex::ALL {
                picture
                    .plane_mut(plane)
                    .view_mut()
                    .copy_from(&input.plane(plane).view());
            }
            picture.extend_borders();
        }
        Ok(())
    }
}
