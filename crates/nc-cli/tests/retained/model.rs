//! What an encoder may keep of pictures between frames, buffer by buffer,
//! from its configuration alone: the formula `retained_samples.rs` checks
//! the encoder's own account (`Encoder::retained_samples`) against,
//! category by category.
//!
//! Sizes are never computed here: each buffer's size is that of a real
//! `nc_common::Plane` (or resampler) of the same geometry, so borders,
//! stride rounding and alignment are the encoder's own. Counts and borders
//! mirror the allocation sites named beside them.

use nc_common::{Plane, PlaneIndex, chroma_len};
use nc_dsp::PlaneResampler;
use nc_encoder::spatial::SpatialConfig;
use nc_encoder::{CodecBackend, Encoder, EncoderConfig, RetainedSamples};

/// Border of the encoder's reconstructions (`nc-encoder` `encoder.rs`
/// `RECON_BORDER`; chroma planes get half, `Picture::new`).
const RECON_BORDER: usize = 64;
/// Borders of the analysis levels (`nc-analysis` `pyramid.rs`
/// `HALF_BORDER`, `QUARTER_BORDER`).
const HALF_BORDER: usize = 32;
const QUARTER_BORDER: usize = 48;
/// The picture being reconstructed, beside one per reference slot
/// (`nc-encoder` `references.rs`, `ReferencePool::new`).
const PICTURE_BEING_CODED: usize = 1;
/// Half and quarter level pairs beside one per reference slot: the pair
/// the next refresh fills (`nc-analysis` `analyzer.rs`, `SlotLevels::new`)
/// and the input's own (`Analyzer::input_levels`).
const LEVELS_BEING_FILLED: usize = 1;
const INPUT_LEVELS: usize = 1;
/// Rows of horizontally upscaled samples the 2:1 bilinear proxy upscaler
/// keeps (`nc-encoder` `source_scale.rs`, `LumaUpscale::Bilinear2x`).
const BILINEAR_ROWS: usize = 3;

/// When the encoder holds a buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// Always.
    Always,
    /// Once a frame has asked for it (allocated on first use).
    AtMost,
}

/// The category of the encoder's account a buffer belongs to
/// (`RetainedSamples`' fields).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    ReferenceReconstructions,
    OtherReconstructions,
    InputLevels,
    ResampledInput,
    ResolutionProbe,
    DerivedStreamSize,
}

/// Buffers of one size.
#[derive(Debug, Clone)]
pub struct Buffers {
    pub what: String,
    /// Heap bytes of each.
    pub bytes: usize,
    pub count: usize,
    pub kept: Kept,
    pub category: Category,
}

impl Buffers {
    /// `count` planes of `(width, height)` with `border`.
    fn planes(
        what: &str,
        (width, height): (usize, usize),
        border: usize,
        count: usize,
        (kept, category): (Kept, Category),
    ) -> Self {
        let plane = Plane::<u8>::new(width, height, border).expect("a plane of the model");
        Self {
            what: format!("{what} {width}x{height}+{border}"),
            bytes: plane.allocated_bytes(),
            count,
            kept,
            category,
        }
    }
}

/// The planes of `count` 4:2:0 pictures of `size` with a luma border of
/// `border` (chroma: half of it, `Picture::new`).
fn pictures(
    what: &str,
    size: (usize, usize),
    border: usize,
    count: usize,
    kind: (Kept, Category),
) -> [Buffers; 2] {
    let chroma = (chroma_len(size.0), chroma_len(size.1));
    let chroma_border = border.div_ceil(2);
    [
        Buffers::planes(&format!("{what} luma"), size, border, count, kind),
        Buffers::planes(
            &format!("{what} chroma"),
            chroma,
            chroma_border,
            2 * count,
            kind,
        ),
    ]
}

/// The work buffers of a Lanczos resampler from `from` to `to` (one
/// plane): the horizontally resampled rows awaiting the vertical pass, and
/// its padded input row.
fn lanczos_scratch(
    what: &str,
    from: (usize, usize),
    to: (usize, usize),
    category: Category,
) -> Vec<Buffers> {
    let total = PlaneResampler::new(from, to).scratch_bytes();
    // `PlaneResampler::new`: output width x input height, when the height
    // changes.
    let rows = if from.1 == to.1 { 0 } else { to.0 * from.1 };
    let buffer = |what: String, bytes: usize| Buffers {
        what,
        bytes,
        count: 1,
        kept: Kept::Always,
        category,
    };
    let sizes = format!("{}x{} to {}x{}", from.0, from.1, to.0, to.1);
    [
        (format!("{what} resampler rows {sizes}"), rows),
        (format!("{what} resampler padded row {sizes}"), total - rows),
    ]
    .into_iter()
    .filter(|&(_, bytes)| bytes > 0)
    .map(|(what, bytes)| buffer(what, bytes))
    .collect()
}

/// One coded layer.
#[derive(Debug, Clone, Copy)]
pub struct Layer {
    /// The size of its pictures, and the size they are coded at.
    pub size: (usize, usize),
    pub coded: (usize, usize),
    /// Reference slots of its pool.
    pub slots: usize,
    /// A layer of a spatial session: the session keeps its visible
    /// reconstruction (`spatial_encode.rs` `SpatialSession::visible_recon`).
    spatial: bool,
}

/// What the encoder was asked beyond its configuration.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct State {
    /// `Encoder::look_ahead` was called and no frame coded yet.
    pub look_ahead_held: bool,
    /// The size `Encoder::set_coded_resolution` last set, if any.
    pub coded_resolution: Option<(usize, usize)>,
}

/// Reference slots of a single-layer stream of the merged `config`
/// (`nc-encoder` `construct.rs` `pool_slots`, `second_reference`): the
/// structure's, and the long-term slot beside them when a long-term or
/// second reference uses it.
fn pool_slots<B: CodecBackend>(config: &EncoderConfig) -> usize {
    let layers = config.temporal_layers;
    let second = nc_encoder::second_reference_enabled(&config.params)
        && (layers == 1 || B::SECOND_REFERENCE_WITH_LAYERS);
    let structure = nc_encoder::reference_slots(layers);
    if second || nc_encoder::long_term_requested(config) {
        structure.max(nc_encoder::long_term_slot(layers) + 1)
    } else {
        structure
    }
}

/// Whether the merged `config` sets `name` above 0.
fn is_set(config: &EncoderConfig, name: &str) -> bool {
    config.params.get(name).is_some_and(|value| value > 0.0)
}

/// Reference slots of each layer's pool in a spatial session
/// (`spatial_encode.rs` `build_spatial_layer_states`): the session's, and
/// up to the high-quality slot of each layer that carries the unified
/// structure's second reference (`structure.unified`, unless a long-term
/// reference or intra refresh has the slot).
fn spatial_pool_slots<B: CodecBackend>(
    config: &EncoderConfig,
    spatial: &SpatialConfig,
    probe: &B,
) -> usize {
    let unified = config
        .params
        .get("structure.unified")
        .is_some_and(|value| value >= 0.5)
        && !is_set(config, "ltr.interval")
        && !is_set(config, "refresh.period")
        && probe.supports_inter()
        && probe.supports_second_reference();
    let session = nc_encoder::spatial::spatial_pool_slots(spatial.layers, spatial.inter_layer);
    if !unified {
        return session;
    }
    (0..spatial.layers)
        .filter(|&layer| {
            let temporal_layers = if layer == 0 || spatial.enhancement_interval == 1 {
                spatial.temporal_layers
            } else {
                1
            };
            temporal_layers == 1 || B::SECOND_REFERENCE_WITH_LAYERS
        })
        .filter_map(|layer| {
            nc_encoder::spatial::spatial_hq_slot(
                spatial.layers,
                spatial.temporal_layers,
                spatial.inter_layer,
                layer,
            )
        })
        .map(|slot| slot + 1)
        .fold(session, usize::max)
}

/// The layers `encoder` codes in `state`, with `probe` (a backend of the
/// same configuration) giving each one's coded size.
pub fn layers<B: CodecBackend>(encoder: &Encoder<B>, probe: &B, state: State) -> Vec<Layer> {
    let config = encoder.config();
    if let Some(spatial) = encoder.spatial_config() {
        let slots = spatial_pool_slots(config, spatial, probe);
        return spatial
            .layer_sizes
            .iter()
            .map(|&size| Layer {
                size,
                coded: probe.coded_size(size.0, size.1),
                slots,
                spatial: true,
            })
            .collect();
    }
    let size = state
        .coded_resolution
        .unwrap_or_else(|| probe.frame_size(config.width, config.height));
    vec![Layer {
        size,
        coded: probe.coded_size(size.0, size.1),
        slots: pool_slots::<B>(config),
        spatial: false,
    }]
}

/// What `layer` keeps in a stream of `stream`-size frames.
fn layer_buffers(layer: &Layer, stream: (usize, usize)) -> Vec<Buffers> {
    let (width, height) = layer.size;
    let mut buffers = Vec::new();
    buffers.extend(pictures(
        "reconstruction",
        layer.coded,
        RECON_BORDER,
        layer.slots + PICTURE_BEING_CODED,
        (Kept::Always, Category::ReferenceReconstructions),
    ));
    // The visible part of a padded reconstruction (`staging.rs` `Padding`)
    // and a spatial layer's visible reconstruction.
    let visible = usize::from(layer.coded != layer.size) + usize::from(layer.spatial);
    if visible > 0 {
        buffers.extend(pictures(
            "visible reconstruction",
            layer.size,
            0,
            visible,
            (Kept::Always, Category::OtherReconstructions),
        ));
    }
    let levels = (Kept::Always, Category::InputLevels);
    let pairs = layer.slots + LEVELS_BEING_FILLED + INPUT_LEVELS;
    let (half, quarter) = ((width / 2, height / 2), (width / 4, height / 4));
    buffers.push(Buffers::planes(
        "half level",
        half,
        HALF_BORDER,
        pairs,
        levels,
    ));
    buffers.push(Buffers::planes(
        "quarter level",
        quarter,
        QUARTER_BORDER,
        pairs,
        levels,
    ));
    // The input's half level at each phase of the luma grid, for the scene
    // matches (`nc-analysis` `source_match.rs` `PhaseLevels`, made when a
    // frame asks for them).
    for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        buffers.push(Buffers::planes(
            "phase half level",
            ((width - x) / 2, (height - y) / 2),
            0,
            1,
            (Kept::AtMost, Category::InputLevels),
        ));
    }
    // A layer coded smaller than the stream owns the caller's frame
    // resampled to its size (`LayerState::input`).
    if layer.size != stream {
        buffers.extend(pictures(
            "resampled input",
            layer.size,
            0,
            1,
            (Kept::Always, Category::ResampledInput),
        ));
    }
    buffers
}

/// The work buffers of the resampler that makes a `to`-size 4:2:0 source
/// from a `from`-size one, each plane by the 2x2 mean where `box_2x` and
/// it is exactly half, else by Lanczos (`source_scale.rs`
/// `PictureResampler`).
fn source_resampler(from: (usize, usize), to: (usize, usize), box_2x: bool) -> Vec<Buffers> {
    let mut buffers = Vec::new();
    for plane in PlaneIndex::ALL {
        let (from, to) = (plane.size_in(from), plane.size_in(to));
        let halved = from == (2 * to.0, 2 * to.1);
        if from != to && !(box_2x && halved) {
            buffers.extend(lanczos_scratch(
                "source",
                from,
                to,
                Category::ResampledInput,
            ));
        }
    }
    buffers
}

/// What a spatial session keeps beside its layers: per step, the source
/// downscaler's and the proxy upscaler's work buffers (`spatial_encode.rs`
/// `build_step_resamplers`).
fn session_buffers(spatial: &SpatialConfig) -> Vec<Buffers> {
    let mut buffers = Vec::new();
    for step in spatial.layer_sizes.windows(2) {
        let (lower, upper) = (step[0], step[1]);
        let exact_2x = (2 * lower.0, 2 * lower.1) == upper;
        if !(spatial.base_box_downscale && exact_2x) {
            // Lanczos on every plane (`PictureResampler::new`).
            buffers.extend(source_resampler(upper, lower, false));
        }
        if spatial.proxy_bilinear && exact_2x {
            buffers.push(Buffers {
                what: format!("proxy upscaler rows to {}", upper.0),
                bytes: BILINEAR_ROWS * upper.0 * size_of::<u16>(),
                count: 1,
                kept: Kept::Always,
                category: Category::OtherReconstructions,
            });
        } else {
            buffers.extend(lanczos_scratch(
                "proxy",
                lower,
                upper,
                Category::OtherReconstructions,
            ));
        }
    }
    buffers
}

/// The half size adaptive resolution switches to (`nc-encoder`
/// `resolution.rs` `half_size`): half, rounded up to even.
fn half_size((width, height): (usize, usize)) -> (usize, usize) {
    let half = |side: usize| side.div_ceil(2).next_multiple_of(2);
    (half(width), half(height))
}

/// Whether `encoder` has the adaptive-resolution probe (`construct.rs`
/// `adaptive_resolution`): `resolution.adaptive` on a single-layer stream
/// configured at its own size, with a backend that scales references, and
/// no intra refresh.
fn has_resolution_probe<B: CodecBackend>(encoder: &Encoder<B>, probe: &B) -> bool {
    let config = encoder.config();
    let stream = (config.width, config.height);
    config
        .params
        .get("resolution.adaptive")
        .is_some_and(|value| value >= 0.5)
        && encoder.spatial_config().is_none()
        && probe.frame_size(stream.0, stream.1) == stream
        && probe.supports_scaled_references()
        && !is_set(config, "refresh.period")
}

/// Every picture-sized buffer the engine and the analysis of `encoder` may
/// hold between frames in `state`.
pub fn buffers<B: CodecBackend>(encoder: &Encoder<B>, probe: &B, state: State) -> Vec<Buffers> {
    let config = encoder.config();
    let stream = (config.width, config.height);
    let layers = layers(encoder, probe, state);
    let mut buffers: Vec<Buffers> = layers
        .iter()
        .flat_map(|layer| layer_buffers(layer, stream))
        .collect();
    if let Some(spatial) = encoder.spatial_config() {
        buffers.extend(session_buffers(spatial));
    } else if layers[0].size != stream {
        // A single-layer stream coded smaller: `PictureResampler::of_stream_source`.
        buffers.extend(source_resampler(stream, layers[0].size, true));
    }
    if state.look_ahead_held {
        // The second frame's levels, at the size the first layer analyses
        // (`startup_lookahead.rs`).
        let (width, height) = layers[0].size;
        let levels = (Kept::Always, Category::InputLevels);
        buffers.push(Buffers::planes(
            "look-ahead half level",
            (width / 2, height / 2),
            HALF_BORDER,
            1,
            levels,
        ));
        buffers.push(Buffers::planes(
            "look-ahead quarter level",
            (width / 4, height / 4),
            QUARTER_BORDER,
            1,
            levels,
        ));
    }
    if has_resolution_probe(encoder, probe) {
        // `resolution_evidence.rs` `HalfSizeProbe`: the halved source, and
        // the stream-size luma plane a half-size picture is displayed into
        // (derived from the input at full size, so its own category in the
        // account until it is removed).
        buffers.push(Buffers::planes(
            "probe halved source",
            half_size(stream),
            0,
            1,
            (Kept::Always, Category::ResolutionProbe),
        ));
        buffers.push(Buffers::planes(
            "probe displayed plane",
            stream,
            0,
            1,
            (Kept::Always, Category::DerivedStreamSize),
        ));
    }
    buffers
}

/// The account `buffers` add up to: what is always held, and beside it
/// what may be (`Kept::AtMost`).
pub fn account(buffers: &[Buffers]) -> (RetainedSamples, RetainedSamples) {
    let (mut always, mut at_most) = (RetainedSamples::default(), RetainedSamples::default());
    for held in buffers {
        let account = match held.kept {
            Kept::Always => &mut always,
            Kept::AtMost => &mut at_most,
        };
        let category = match held.category {
            Category::ReferenceReconstructions => &mut account.reference_reconstructions,
            Category::OtherReconstructions => &mut account.other_reconstructions,
            Category::InputLevels => &mut account.input_levels,
            Category::ResampledInput => &mut account.resampled_input,
            Category::ResolutionProbe => &mut account.resolution_probe,
            Category::DerivedStreamSize => &mut account.derived_stream_size,
        };
        *category += held.bytes * held.count;
    }
    (always, at_most)
}
