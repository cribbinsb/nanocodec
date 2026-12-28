//! Mid-stream reconfiguration: frame rate, key interval, stream and coded resolution
//! (including adaptive coded resolution and the evidence it decides on),
//! and intra refresh.

use super::construct::{check_dimensions, max_quantizer};
use super::plugged_spatial::UnitPictures;
use super::staging::{padding_buffers, visible_luma, visible_source_luma};
use super::{Encoder, FrameMetadata, RECON_BORDER};
use crate::backend::{CodecBackend, FrameType};
use crate::config::{ConfigError, EncoderConfig, FrameRate};
use crate::delay::fixed_pattern;
use crate::ltr::anchors_requested;
use crate::rate_control::api::TemporalPattern;
use crate::refresh::{IntraRefresh, MIN_REFRESH_PERIOD, RefreshSweep};
use crate::resolution::{CodedScale, half_size};
use crate::source_scale::PictureResampler;
use crate::structure::longest_reference_distance;
use nc_analysis::link::MAX_REFERENCE_SLOTS;
use nc_common::{Picture, PlaneView, SourceFetch};

impl<B: CodecBackend> Encoder<B> {
    /// Untimed frames from the next one on are one frame of `rate` apart
    /// (a camera changing its rate without passing timestamps): rate
    /// control budgets each for that time and `FrameMetadata::timestamp_us`
    /// advances by it. Timestamped frames ([`Encoder::encode_at`]) follow
    /// their own intervals, so a rate change needs nothing there. The
    /// signalled timing is unchanged; streams whose rate changes should use
    /// `TimingSignal::Variable`.
    ///
    /// # Errors
    ///
    /// [`ConfigError::FrameRate`] for a zero numerator or denominator.
    pub fn set_frame_rate(&mut self, rate: FrameRate) -> Result<(), ConfigError> {
        if rate.num == 0 || rate.den == 0 {
            return Err(ConfigError::FrameRate);
        }
        self.timeline.set_rate(rate);
        self.nominal_rate = rate;
        self.key_clock.set_nominal(self.timeline.nominal_us());
        self.reconfigure_plugged_rate();
        Ok(())
    }

    /// Scheduled keys are `frames` nominal frame intervals apart from now on
    /// ([`EncoderConfig::intra_period`]). On a timestamped stream that is a
    /// time, `frames` over the nominal rate, however many captures come.
    ///
    /// The new interval counts from the last key, scheduled or requested, and
    /// holds for the inputs given after the call; with a frame of delay the
    /// input that waits is still coded as no key. The call itself asks for no
    /// key and resets nothing. But an interval shorter than what has passed
    /// since the last key makes the next input due, as the interval promises
    /// how far apart keys are at most: that input is the key, and the one after
    /// comes a whole interval later. [`Encoder::request_keyframe`] beside the
    /// call gives the same one key. The interval in force changes nothing.
    ///
    /// Rate control hears of it at once: what is left of the last key's cost is
    /// repaid over the new interval, and later keys are sized for it. At a fixed
    /// quantizer the codecs whose key quantizer follows the interval (HEVC, VVC)
    /// use the new one from the next key on. A long-term reference
    /// (`ltr.interval`) keeps the greatest age it was created with, which the
    /// stream's headers may be sized to: in a stream created with an interval
    /// under [`MAX_REFERENCE_AGE`](crate::MAX_REFERENCE_AGE) frames, a loss
    /// that would need an older one costs a key.
    ///
    /// # Errors
    ///
    /// [`ConfigError::IntraPeriod`] for 0, and [`ConfigError::IntraRefresh`]
    /// while intra refresh replaces the scheduled keys; the encoder is
    /// unchanged.
    pub fn set_key_interval(&mut self, frames: u32) -> Result<(), ConfigError> {
        if frames == 0 {
            return Err(ConfigError::IntraPeriod);
        }
        if self.refresh.is_some() {
            return Err(ConfigError::IntraRefresh(
                "no scheduled keys to space: turn intra refresh off before setting a key interval",
            ));
        }
        if !self.delay.keep_key_interval(frames) {
            self.change_key_interval(frames);
        }
        Ok(())
    }

    /// Scheduled keys are `frames` apart for the inputs given from now on.
    pub(super) fn change_key_interval(&mut self, frames: u32) {
        if frames == self.config.intra_period {
            return;
        }
        self.config.intra_period = frames;
        self.key_clock.change_period(self.timeline.next_ordinal());
        if self.config.key_qp_offset.is_none() {
            self.backend.set_key_interval(frames);
        }
        self.info.set_key_period(frames);
        self.send_encoder_info();
        self.sync_key_period();
    }

    /// Code the next frame at `width` x `height` (visible size): a key frame
    /// starting a new coded video sequence with new parameter sets or
    /// sequence header, every reference replaced. Rate control keeps its
    /// models (normalised by the content complexity, which follows the
    /// picture size) and its buffer and debt, so the first frames after the
    /// switch are sized from what it has learned (the controller is told
    /// the new sizes, and restarts what it lays out per picture size); the frame index,
    /// timestamps, the periodic key schedule and intra refresh continue. A
    /// long-term reference restarts with the key frame. Input frames from
    /// then on must have the new size.
    ///
    /// With a frame of delay an input that waits is coded at its own size
    /// first, when it would be without the call; until then
    /// [`Encoder::config`] and [`Encoder::reconstruction`] are the old size's.
    ///
    /// # Errors
    ///
    /// The dimensions the backend rejects (the encoder is unchanged).
    pub fn set_resolution(&mut self, width: usize, height: usize) -> Result<(), ConfigError> {
        if (width, height) == self.input_size() {
            return Ok(());
        }
        let next = self.resized(width, height)?;
        if self.delay.holds_input() {
            return self.delay.resize_after_waiting(width, height);
        }
        self.continue_as(next);
        Ok(())
    }

    /// An encoder of this one's settings at `width` x `height`, before its
    /// first frame.
    fn resized(&self, width: usize, height: usize) -> Result<Self, ConfigError> {
        // The caller's layer count: `self.config` holds the configured one
        // (`configured_temporal_layers`), which would read as the caller's.
        let mut next = Self::new_delayed(EncoderConfig {
            width,
            height,
            temporal_layers: self.caller_temporal_layers,
            ..self.config.clone()
        })?;
        let refresh = self.refresh.as_ref().map(RefreshSweep::settings);
        if refresh.is_some() {
            next.set_intra_refresh(refresh)?;
        }
        Ok(next)
    }

    /// Switch to `width` x `height`, a size [`Encoder::set_resolution`] accepted
    /// while an input of the old size waited.
    pub(super) fn switch_resolution(&mut self, (width, height): (usize, usize)) {
        let next = self
            .resized(width, height)
            .expect("the size was accepted when it was asked for");
        self.continue_as(next);
    }

    /// Go on as `next`, this stream at another size ([`Self::resized`]): what
    /// carries over the switch moves into it.
    fn continue_as(&mut self, mut next: Self) {
        next.backend.continue_from(&self.backend);
        next.info = self.info.clone();
        next.send_encoder_info();
        next.packet_loss_rate = self.packet_loss_rate;
        next.reconstruction_read = self.reconstruction_read;
        next.rate_trace = self.rate_trace;
        next.rate_trace_warnings = self.rate_trace_warnings;
        // The controller carries on, told the new sizes (its `configure`:
        // `RateConfig::layers`' pixels), from which it restarts what is laid
        // out per picture size (`DefaultController` restarts its layer controllers
        // there).
        next.plugged = self.plugged.take();
        if let Some(plugged) = next.plugged.as_mut().filter(|_| self.spatial.is_some()) {
            // The new structure numbers its pictures from 0 again: a report
            // on a unit coded before names none of them.
            plugged.unit_pictures = UnitPictures::default();
        }
        if let Some(config) = self.spatial.as_ref().and_then(|s| s.rate_config) {
            next.note_plugged_spatial_config(config);
        }
        next.reconfigure_plugged_rate();
        if next.refresh.is_some() {
            next.sync_key_period();
        }
        next.next_index = self.next_index;
        next.timeline = self.timeline.clone();
        next.key_clock = self.key_clock.clone();
        next.layer.last_key_index = self.layer.last_key_index;
        next.layer.cadence_origin = self.layer.cadence_origin;
        next.random = self.random.take();
        next.set_up_plugged_block_syntax();
        next.force_keyframe = true;
        // Set for the next input, which has the new size.
        next.forced_quantizer = self.forced_quantizer.take();
        next.key_offsets = self.key_offsets.take();
        *self = next;
    }

    /// Code the following frames at `width` x `height` (at most the stream
    /// size) without a key frame: inter frames predict from references of
    /// the old size by the codec's scaled prediction (AV1 §7.11.3.3), and
    /// the stream keeps its size, which the backend signals as every
    /// frame's render size so players display at a constant size. Rate
    /// control, the temporal structure, the reference slots, timestamps and
    /// key schedule carry on. The engine's own reference pictures and the
    /// analyzer's reference sources are resampled to the new size as
    /// proxies for its decisions; the backend keeps the exact pictures it
    /// predicts from. Input frames stay at the stream size and are
    /// resampled to the coded size. It takes effect at once, also between an
    /// anchor and the picture shown before it (`structure.delay_frames`), where
    /// the encoder's own switch (`resolution.adaptive`) waits for the next mini-GOP.
    ///
    /// # Errors
    ///
    /// A backend without scaled references (`set_resolution` switches
    /// with a key frame instead), intra refresh (its sweep is laid out for
    /// one size), or dimensions the engine or backend rejects; the encoder
    /// is unchanged.
    pub fn set_coded_resolution(&mut self, width: usize, height: usize) -> Result<(), ConfigError> {
        if self.spatial.is_some() {
            return Err(ConfigError::SpatialScalability(
                "set_coded_resolution is not supported with spatial layers",
            ));
        }
        if (width, height) == (self.layer.width, self.layer.height) {
            return Ok(());
        }
        if !self.backend.supports_scaled_references() {
            return Err(ConfigError::Resolution(
                "this codec cannot predict across picture sizes: use set_resolution",
            ));
        }
        if self.refresh.is_some() {
            return Err(ConfigError::Resolution("not with intra refresh"));
        }
        let multiple = 1usize << self.backend.min_block_log2();
        let picture = EncoderConfig {
            width,
            height,
            ..self.config.clone()
        };
        let coded = self.backend.coded_size(width, height);
        check_dimensions(&picture, coded, multiple)?;
        let bad_dims = |_| ConfigError::Dimensions {
            width,
            height,
            multiple,
        };
        let pool = self
            .layer
            .references
            .as_ref()
            .expect("references are present between frames");
        let resampled = pool
            .resampled(coded.0, coded.1, RECON_BORDER)
            .map_err(bad_dims)?;
        let padding = padding_buffers(&picture, coded).map_err(bad_dims)?;
        let scaler = PictureResampler::of_stream_source(
            (self.config.width, self.config.height),
            (width, height),
        );
        // The resampled frame's picture, at the new coded size.
        let input = match scaler {
            Some(_) => Some(Picture::new(width, height, 0).map_err(bad_dims)?),
            None => None,
        };
        // Before the first frame no slot holds a picture.
        let held = if self.next_index > 0 {
            pool.slot_pictures()
        } else {
            [None; MAX_REFERENCE_SLOTS]
        };
        // The backend's check is the one that can refuse sizes the engine
        // accepted; the analyzer's resize then fails only where the
        // padding and scaler above already did.
        self.backend.set_frame_size(width, height, &held)?;
        if let Some(analyzer) = self.layer.analyzer.as_mut() {
            analyzer.resize(width, height).map_err(bad_dims)?;
        }
        if self.next_index > 0 && self.switched_recon.is_none() {
            self.switched_recon = Some(self.reconstruction().clone());
        }
        self.layer.references = Some(resampled);
        self.layer.padding = padding;
        self.scaler = scaler;
        self.layer.input = input;
        (self.layer.width, self.layer.height) = (width, height);
        (self.layer.coded_width, self.layer.coded_height) = coded;
        self.reconfigure_plugged_rate();
        // The reuse term's per-cell history is laid out for the old size.
        if let Some(old) = self.layer.reuse.as_ref() {
            self.layer.reuse = Some(old.restarted());
            self.layer.reuse_last_frame = None;
        }
        Ok(())
    }

    /// Under `resolution.adaptive`, measure an inter frame's displayed
    /// error and the half size's floor when the policy asks for evidence
    /// (`resolution_evidence.rs`). `stream_luma` is the luma of the
    /// caller's stream-size frame, read in place; `coded_source` and `recon`
    /// are the frame's coded-size source and reconstruction.
    pub(super) fn gather_resolution_evidence(
        &mut self,
        stream_luma: &PlaneView<'_>,
        coded_source: &mut SourceFetch<'_>,
        recon: &Picture,
    ) {
        let (Some(policy), Some(probe)) =
            (self.resolution.as_mut(), self.resolution_probe.as_mut())
        else {
            return;
        };
        if !policy.wants_evidence() {
            return;
        }
        let coded = (self.layer.width, self.layer.height);
        let sample = match self.scaler {
            None => probe.full_size(
                &self.dsp,
                &visible_source_luma(coded_source, coded),
                &visible_luma(recon, coded),
            ),
            Some(_) => probe.half_size(
                &self.dsp,
                stream_luma,
                &visible_source_luma(coded_source, coded),
                &visible_luma(recon, coded),
            ),
        };
        policy.add_evidence(sample);
    }

    /// After an inter frame that was planned (`last`: not held, dropped or a
    /// repeat) under `resolution.adaptive`, once its buffers are back in place
    /// (a new size replaces them): hand rate
    /// control's planned step (the controller's inter level as last kept) to
    /// the policy (`resolution.rs`) and switch the coded size for the next
    /// frame when it says so, or with a frame of delay for the next mini-GOP.
    pub(super) fn adapt_coded_resolution(&mut self, last: &FrameMetadata) {
        let copied = !last.codes_picture() || last.repeat;
        if last.frame_type != FrameType::Inter || copied {
            return;
        }
        let level = self.plugged_inter_level();
        let (Some(policy), Some(level)) = (self.resolution.as_mut(), level) else {
            return;
        };
        // An intra-refresh sweep is laid out for the size it started at.
        if self.refresh.is_some() {
            return;
        }
        let largest = self.quantizer_steps[max_quantizer(self.config.codec) as usize];
        let planned = self.rate_steps[(level as usize).min(self.rate_steps.len() - 1)];
        policy.observe(planned / largest);
        // With a frame of delay the pictures of a mini-GOP are not coded in the
        // order they are shown: a switch among them would show the sizes in turns.
        if self.structure.is_delayed() && !self.structure.at_mini_gop_start(false) {
            return;
        }
        let Some(scale) = policy.switch() else {
            return;
        };
        let (width, height) = match scale {
            CodedScale::Full => (self.config.width, self.config.height),
            CodedScale::Half => half_size(self.config.width, self.config.height),
        };
        // The policy only runs where switching is supported (checked at
        // creation), and both sizes passed the dimension checks then.
        self.set_coded_resolution(width, height)
            .expect("adaptive resolution sizes are valid");
    }

    /// Enable intra refresh (`refresh.rs`) instead of periodic key frames, or
    /// disable it (`None`); takes effect at the next frame. An adaptive
    /// temporal structure is held flat while it is on (the sweep starts with
    /// the first flat frame); a fixed layered structure sweeps on its
    /// base-layer frames only, over as many of them as cover the period. With a
    /// frame of delay the patterns stay as they are chosen or fixed (`refresh.rs`).
    ///
    /// # Errors
    ///
    /// [`ConfigError::IntraRefresh`] with spatial layers, without inter
    /// frames, for a backend that cannot recover by it, beside an explicit
    /// second reference or anchors, or for a period below [`MIN_REFRESH_PERIOD`].
    pub fn set_intra_refresh(&mut self, refresh: Option<IntraRefresh>) -> Result<(), ConfigError> {
        if let Some(settings) = refresh {
            if self.spatial.is_some() {
                return Err(ConfigError::IntraRefresh(
                    "not supported with spatial layers",
                ));
            }
            if !self.backend.supports_inter() {
                return Err(ConfigError::IntraRefresh(
                    "the backend codes no inter frames",
                ));
            }
            // A backend that does not keep its own choices inside the
            // window's rules (`CodecBackend::INTRA_REFRESH`) would let a
            // decoder stay wrong after a loss: the sweep would silently
            // replace keys with nothing.
            if !B::INTRA_REFRESH {
                return Err(ConfigError::IntraRefresh(
                    "the codec cannot recover by intra refresh (VP9, AV2)",
                ));
            }
            if self.refresh.is_none() && !self.backend.intra_refresh_can_start() {
                return Err(ConfigError::IntraRefresh(
                    "the stream cannot recover by a sweep started now (VVC: an SPS without \
                     sps_gdr_enabled_flag, so set it when the encoder is created; AV1: frame ids, \
                     as with a long-term reference)",
                ));
            }
            // A block predicting from the HQ frame may reach back past the
            // sweep's clean region: an explicit `refs.second` refuses the
            // sweep, the unified plan (a default) is suspended for it below.
            if self.layer.second.as_ref().is_some_and(|s| !s.is_planned()) {
                return Err(ConfigError::IntraRefresh("not with a second reference"));
            }
            if anchors_requested(&self.config.params) {
                return Err(ConfigError::IntraRefresh(
                    "not with anchors, which need key frames",
                ));
            }
            if settings.period < MIN_REFRESH_PERIOD {
                return Err(ConfigError::IntraRefresh("period below 2 frames"));
            }
            // An adaptive structure is held flat for the sweep: layers the
            // caller asked for would silently not be coded. Asked for at
            // creation without `layers.adaptive`, the sweep selects the
            // fixed structure instead (`fixed_layers_for_refresh`).
            if self.caller_temporal_layers > 1
                && self.structure.is_adaptive()
                && !self.delay.is_on()
            {
                return Err(ConfigError::IntraRefresh(
                    "the adaptive temporal layers (layers.adaptive 1) would be coded flat: use \
                     fixed layers (layers.adaptive 0, the default when intra refresh is set at \
                     creation), whose base layer the sweep runs on",
                ));
            }
        }
        if let Some(second) = self.layer.second.as_mut() {
            second.suspend(refresh.is_some());
        }
        let delayed = self.delay.is_on();
        self.structure.set_hold_flat(refresh.is_some() && !delayed);
        if refresh != self.refresh.as_ref().map(RefreshSweep::settings) {
            // An adaptive structure is held flat (the sweep runs on every
            // frame); a fixed layered one sweeps on its base-layer frames.
            let base_spacing = if self.structure.is_adaptive() {
                1
            } else {
                longest_reference_distance(self.config.temporal_layers)
            };
            self.refresh = refresh.map(|settings| {
                let sweep = RefreshSweep::new(
                    settings,
                    self.layer.coded_width,
                    1 << self.backend.min_block_log2(),
                    self.backend.loop_filter_reach(),
                );
                if delayed {
                    let fixed = fixed_pattern(&self.config);
                    let longest = fixed.unwrap_or(TemporalPattern::LayeredPairs).period();
                    sweep.with_varying_spacing(longest.into(), fixed.is_some())
                } else {
                    sweep.with_frame_spacing(base_spacing)
                }
            });
        }
        self.sync_key_period();
        Ok(())
    }

    /// Tell rate control the key period as it now stands: the
    /// controller's configuration when its interval changed (at once:
    /// turning refresh on removes the periodic key a controller could
    /// otherwise have waited for).
    pub(super) fn sync_key_period(&mut self) {
        self.reconfigure_plugged_key_period();
    }
}

#[cfg(test)]
mod tests {
    use super::super::engine_trial;
    use super::*;
    use crate::params::RateParams;
    use crate::rate_control::RateControlConfig;

    #[test]
    fn rate_control_started_after_a_frame_rate_change_runs_at_the_new_rate() {
        let mut encoder = engine_trial::tests::encoder();
        encoder
            .set_frame_rate(FrameRate { num: 15, den: 1 })
            .unwrap();
        // The default controller's engine, as `set_rate_control` builds it.
        let controller = encoder
            .new_layer_rate_controller(
                RateControlConfig::new(300_000),
                &RateParams::from_overrides(&encoder.config.params),
            )
            .expect("rate control on");
        assert_eq!(controller.nominal_fps(), 15.);
    }
}
