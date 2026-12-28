//! Measures a picture for the anchors' schedule (`anchor_schedule.rs`) before its place in
//! the stream is decided: against the picture it would otherwise read, against the key
//! frame, and alone.

use nc_analysis::pyramid::Pyramid;
use nc_common::RawFrame;

use super::Encoder;
use crate::backend::CodecBackend;
use crate::params::AnalysisParams;

impl<B: CodecBackend> Encoder<B> {
    /// Decide whether `picture`, to be coded as picture `index`, is an anchor or renews the
    /// key, where one may be due. With a frame of delay the picture that waits may not be
    /// coded yet: the later one is then compared with the one before both. A picture of
    /// another size than the stream is coded at cannot be measured.
    pub(super) fn consider_anchor(&mut self, picture: RawFrame<'_>, index: u64) {
        let Some(key) = self.ltr.as_ref().and_then(|ltr| ltr.key_link(index)) else {
            return;
        };
        if (self.ltr.as_mut()).is_none_or(|ltr| ltr.considers_anchor(index).is_none()) {
            return;
        }
        let before = self.structure.peek(index, false).reference;
        let step = self.reuse_sample_step();
        let search = AnalysisParams::from_overrides(&self.config.params).search_config();
        let luma = picture.luma();
        let size = (luma.width(), luma.height());
        let held = self.anchor_levels.take();
        let mut levels = held
            .filter(|(of, _)| *of == size)
            .or_else(|| Some((size, Pyramid::new(size.0, size.1).ok()?)));
        let costs = levels.as_mut().zip(self.layer.analyzer.as_mut()).and_then(
            |((_, levels), analyzer)| {
                levels.invalidate();
                levels.build_view(&self.dsp, &luma);
                analyzer.reference_costs(levels, [before, key], step, &search)
            },
        );
        self.anchor_levels = levels;
        if let Some(schedule) = (self.ltr.as_mut()).and_then(|ltr| ltr.considers_anchor(index)) {
            schedule.judge(index, costs);
        }
    }
}
