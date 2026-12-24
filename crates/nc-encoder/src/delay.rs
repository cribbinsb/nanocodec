//! A frame of constant delay (`structure.delay_frames`): what the setting
//! means to the engine and which configurations it is not made for.
//!
//! With it every picture leaves one input after its own, and the encoder may
//! predict from the picture shown next: the temporal structure offers its B
//! patterns beside those coded in order (`structure.rs`), and any may follow
//! any other. Frame indices stay display order, so everything that counts from
//! them (picture order counts, the QP cadence, the high-quality tier of
//! `second_reference.rs`) keeps its places.
//!
//! **Repeats** (frame hold, `hold.rs`). An input that repeats the one before it
//! has nothing to predict across, so it takes no part in a B pattern, whichever
//! place it falls on: it is coded in order after the picture it repeats, where
//! frame hold treats it as in any stream (nothing is sent, or with
//! `hold.code_skip` a repeat frame, a copy of the picture just before it).
//!
//! ```text
//! input     1    2    3    4             2 repeats 1: 1 is coded in order at 2's arrival, then 2
//! input     1    2    3    4             3 repeats 2: 3 is coded at its arrival, and 4 waits for 5
//! ```
//!
//! No input leaves later than one input after its own, so pictures are shown
//! one interval after capture throughout.
//!
//! **Losses.** With a long-term reference (`ltr.rs`) a reported loss is repaired by
//! the next picture coded, but never by one of a B pattern: the input that waits is
//! coded in order at once, from the acknowledged reference (or as a key), and a
//! new mini-GOP starts behind it. So the repair is the next picture shown.
//! The picture between two anchors is never one: it reads both, and nothing
//! reads it. Anchors that later mini-GOPs predict from are marked, no others.
//! Without a long-term reference the next input is a key, as if it were asked for.
//!
//! **Motion search range.** An anchor's motion spans the intervals to its
//! reference, so the searches' ranges grow with the reference's distance up to
//! it ([`search_config`]), in every codec and at every preset.
//!
//! The input queue is `encoder/delay_queue.rs`.

use nc_analysis::motion::SearchConfig;

use crate::config::{ConfigError, EncoderConfig};
use crate::params::{AnalysisParams, LayerParams, ParamOverrides, StructureParams};
use crate::rate_control::api::TemporalPattern;

/// The motion search settings of `params`: with a frame of delay the coarse
/// search's window and the predictive walk's budget grow with the reference's
/// distance, up to the farthest anchor's. In their range for one interval the
/// anchors lost motion the picture between then lost too.
pub(crate) fn search_config(params: &ParamOverrides) -> SearchConfig {
    let mut search = AnalysisParams::from_overrides(params).search_config();
    if delays_output(params) {
        for scale in [
            &mut search.hme_distance_scale,
            &mut search.predict.distance_scale,
        ] {
            *scale = (*scale).max(TemporalPattern::LayeredPairs.period());
        }
    }
    search
}

/// Whether `params` let pictures leave one input after their own
/// (`structure.delay_frames` 1). Backends whose streams must signal the
/// reordering read it too.
#[must_use]
pub fn delays_output(params: &ParamOverrides) -> bool {
    StructureParams::from_overrides(params).delay_frames >= 0.5
}

/// The one pattern of the stream `config` describes, with a frame of delay:
/// `structure.pattern`, else that of the layers `layers.adaptive` 0 fixes, pairs for
/// one (the delay is there for them, and they have one); `None` where each mini-GOP's
/// is chosen.
pub(crate) fn fixed_pattern(config: &EncoderConfig) -> Option<TemporalPattern> {
    pattern_setting(&config.params).or_else(|| match config.temporal_layers {
        _ if LayerParams::from_overrides(&config.params).chooses() => None,
        1 => Some(TemporalPattern::Pairs),
        layers => TemporalPattern::of_layers(layers),
    })
}

/// The pattern `params` fix for the whole stream (`structure.pattern`).
pub(crate) fn pattern_setting(params: &ParamOverrides) -> Option<TemporalPattern> {
    // Rounded: the parameter is a small pattern code, and in range.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let code = StructureParams::from_overrides(params).pattern.round() as u8;
    TemporalPattern::of_code(code)
}

/// Refuse a configuration a frame of delay is not made for, in a codec that
/// signals the B patterns' temporal layers or not (`reordered_layers`).
///
/// # Errors
///
/// [`ConfigError::Unsupported`] naming the setting that is in the way.
pub(crate) fn check(config: &EncoderConfig, reordered_layers: bool) -> Result<(), ConfigError> {
    let pattern = pattern_setting(&config.params);
    if !delays_output(&config.params) {
        return if pattern.is_none() {
            Ok(())
        } else {
            Err(ConfigError::Unsupported(
                "structure.pattern: only with structure.delay_frames (without it, layers.count with layers.adaptive 0)",
            ))
        };
    }
    let refused = if pattern.is_some_and(|p| p.layers() > config.temporal_layers) {
        "structure.pattern: a pattern of more temporal layers than the stream has (layers.count)"
    } else if config.temporal_layers > 1
        && !reordered_layers
        && pattern.is_some_and(TemporalPattern::reorders)
    {
        "structure.pattern: this codec's B patterns have one temporal layer, so not in a stream of more (layers.count)"
    } else {
        return Ok(());
    };
    Err(ConfigError::Unsupported(refused))
}
