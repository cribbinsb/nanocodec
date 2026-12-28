/*
 * nanocodec: low-latency H.264 / HEVC / AV1 / VP9 encoder and decoder, C API.
 *
 * Link with the static or shared library built from crates/nc-capi with
 * `cargo build --profile capi -p nanocodec-capi` (target/capi/libnanocodec.a
 * or .so; the static library also needs -lpthread -ldl -lm).
 * examples/encode.c shows the whole life cycle.
 *
 * Every function returns an nc_status; nothing is thrown across this
 * interface, and an internal panic returns NC_ERROR_INTERNAL instead of
 * aborting (in the capi profile, which unwinds; a --release build aborts).
 * An encoder or decoder may be called from any thread, but only by one at a time.
 *
 * This header mirrors crates/nc-capi/src/ffi.rs, ffi_decoder.rs and ffi_rtp.rs; tools/ci/capi_check.sh
 * compiles and runs the example against it.
 */
#ifndef NANOCODEC_H
#define NANOCODEC_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef enum nc_status {
    NC_OK = 0,
    NC_ERROR_INVALID_ARGUMENT = -1, /* null pointer, unknown enum value */
    NC_ERROR_CONFIG = -2,           /* the configuration was rejected */
    NC_ERROR_FRAME = -3,            /* frame size or layout mismatch */
    NC_ERROR_RATE_CONTROL = -4,     /* invalid bitrate settings */
    NC_ERROR_INTERNAL = -5,         /* internal error: destroy the encoder or
                                       decoder; later calls on it return this too */
    NC_ERROR_RTP = -6               /* malformed RTP packet, or a unit RTP cannot carry */
} nc_status;

/* nc_encoder_config.codec */
#define NC_CODEC_H264 0u /* output: Annex-B access units */
#define NC_CODEC_HEVC 1u /* output: Annex-B access units */
#define NC_CODEC_AV1 2u  /* output: AV1 temporal units (OBUs) */
#define NC_CODEC_VP9 3u  /* output: VP9 frame / Annex-B superframe packets */

/* nc_frame.format: 8-bit 4:2:0 layouts */
#define NC_FORMAT_I420 0u /* planes: Y, Cb, Cr */
#define NC_FORMAT_YV12 1u /* planes: Y, Cr, Cb */
#define NC_FORMAT_NV12 2u /* planes: Y, interleaved CbCr */

typedef struct nc_encoder nc_encoder;

typedef struct nc_encoder_config {
    uint32_t codec;
    uint32_t width, height;     /* visible size, even */
    uint32_t fps_num, fps_den;  /* nominal frame rate */
    uint32_t quantizer;         /* fixed QP (AV1: qindex), or the bitrate seed */
    uint32_t intra_period;      /* frames between key frames */
    uint32_t temporal_layers;   /* 0 = the codec's own structure (the default; H.264
                                   codes gated L1T3), 1 = flat, 2 = fixed L1T2, 3 = fixed
                                   L1T3 (hierarchical P, top layer droppable); a
                                   layers.* nc_param wins over it */
    uint32_t intra_refresh_period; /* frames per refresh sweep; 0 = periodic keys */
    uint32_t ltr_interval;      /* frames between long-term reference marks; 0 = none */
    uint32_t target_kbps;       /* 0 = fixed quantizer */
    uint32_t peak_kbps;         /* 0 = twice the target */
    uint32_t buffer_ms;         /* 0 = 1000 ms */
    uint8_t frame_drop;         /* drop frames rather than overflow the buffer */
    uint8_t strict_buffer;      /* never pass one buffer (re-code at 1.0, a hard VBV) */
    uint8_t colour[3];          /* primaries, transfer, matrix (ISO/IEC 23091-2); 0,0,0 = unsignalled */
    uint8_t full_range;         /* full-range samples */
    uint8_t timing;             /* header timing: 0 nominal, 1 constant, 2 variable rate */
    uint8_t film_grain;         /* AV1 film grain synthesis; other codecs: NC_ERROR_CONFIG */
    float film_grain_strength;  /* relative to the measured source noise; 0 = the default */
    uint8_t still_camera;       /* still-camera noise handling over the preset: noise skip and
                                   skip-aware budget (AV1 also the noise split); lowers the bitrate
                                   on still noisy scenes; off in every preset; on AV1 a long still
                                   stream may run slightly over target; nc_param entries still win */
    float psy_rd;               /* psychovisual RD strength 0..8 (texture retention in mode decision,
                                   SVT-AV1 ac-bias / x264 psy-rd style; lowers PSNR/VMAF/MS-SSIM);
                                   0 = off, the default; wins over a psy.rd_strength nc_param */
} nc_encoder_config;

typedef struct nc_param {
    const char *name; /* as listed by `nanocodec params`, e.g. "scene.detect" */
    float value;
} nc_param;

typedef struct nc_frame {
    uint32_t format;
    const uint8_t *planes[3]; /* NV12 uses two */
    size_t strides[3];        /* bytes between rows */
    int64_t timestamp_us;     /* capture time, if has_timestamp */
    uint8_t has_timestamp;    /* budgets rate control on real frame intervals */
} nc_frame;

typedef struct nc_packet {
    const uint8_t *data; /* valid until the next call on this encoder; NULL if size 0 */
    size_t size;         /* 0: send nothing (frame dropped or held, or it waits:
                            "A frame of delay" below) */
    uint64_t index;
    int64_t timestamp_us;
    uint8_t keyframe;
    uint8_t temporal_layer;
    uint8_t dropped;     /* rate control dropped it, or it repeats the picture */
    uint32_t quantizer;
} nc_packet;

/* Per-layer sidecar entry for spatial SVC packets (nc_encoder_packet_layers). */
typedef struct nc_layer_frame {
    uint8_t spatial_id;             /* 0 = base (S0), 1 = S1, 2 = S2 */
    uint8_t temporal_layer;         /* 0..2 */
    uint8_t droppable;              /* non-zero: droppable without breaking its spatial layer */
    uint8_t inter_layer_ref;        /* non-zero: predicts from spatial_id - 1 in this packet */
    uint32_t operating_point_mask;  /* bit i = 1 when operating point i includes this layer */
    uint32_t width, height;         /* visible size of this layer picture */
    size_t byte_offset;             /* offset in nc_packet.data */
    size_t byte_len;                /* byte length of this layer frame */
    uint32_t quantizer;
} nc_layer_frame;

/* Defaults for `codec`: 30 fps, starting quantizer, key frame every 300. */
nc_status nc_encoder_config_default(nc_encoder_config *config, uint32_t codec,
                                    uint32_t width, uint32_t height);

/* Create an encoder; `params` may be NULL when `param_count` is 0. */
nc_status nc_encoder_create(const nc_encoder_config *config, const nc_param *params,
                            size_t param_count, nc_encoder **out);

void nc_encoder_destroy(nc_encoder *encoder);

/* Encode one frame; the packet is borrowed until the next call. */
nc_status nc_encoder_encode(nc_encoder *encoder, const nc_frame *frame, nc_packet *packet);

/*
 * A frame of delay (B frames): off unless the nc_param "structure.delay_frames"
 * is 1. Every picture is then shown one frame interval after its capture. What
 * changes for the caller:
 *
 *  - A frame may give no packet (it waits for the next one: size 0, dropped 0)
 *    or two. After every nc_encoder_encode fetch further ones with
 *    nc_encoder_next_packet until size is 0, and send them in that order. Packets
 *    not fetched yet come first out of the next call.
 *  - A dropped picture may have no packet that says so. The timestamps do: a
 *    packet has the timestamp_us of its own frame, and once the packets of a call
 *    are fetched, an earlier frame whose timestamp has not come was dropped or held.
 *    (The index does not tell: some of those frames take one and some do not.)
 *  - At the end of the stream nc_encoder_flush gives the last ones.
 *  - H.264 and HEVC packets come in decoding order: nc_packet.index and
 *    timestamp_us are those of the picture the packet shows, and step back. A
 *    container needs them as presentation times. AV1 and VP9 packets come in display
 *    order, one picture shown in each; one may also carry the picture after it,
 *    and nc_encoder_packet_references names packets, as nc_encoder_acknowledge
 *    and nc_encoder_report_loss take them.
 *  - The decoder needs no setting: see nc_decoder_next_picture.
 *  - After nc_encoder_set_resolution frames have the new size at once. A frame of
 *    the old size may still wait: its packet comes with the next frame's.
 *  - For Chrome's own WebRTC receiver use AV1 or VP9 with the delay, or H.264 without
 *    it: Chrome does not play H.264 with B frames (docs/handoff/rtp.md).
 *  - Spatial layers (AV1, VP9): nc_encoder_packet_layers describes the packet's bytes
 *    layer by layer, which may be two pictures of a layer, or a few bytes that show one
 *    sent before.
 *
 * Without it every frame gives its packet at once, and the calls below nothing.
 */

/* The next packet ready to be sent (size 0: none), borrowed until the next call. */
nc_status nc_encoder_next_packet(nc_encoder *encoder, nc_packet *packet);

/* Spatial-layer sidecar entries of the latest encoded packet (0 on single-layer
 * streams); borrowed until the next call on this encoder. */
nc_status nc_encoder_packet_layers(const nc_encoder *encoder,
                                   const nc_layer_frame **layers, size_t *count);

/* Coded-frame indices (nc_packet.index) the latest encoded packet predicts
 * from, for RTP dependency signalling (*count 0 and *references NULL on key,
 * intra-only, dropped or held packets, and after nc_encoder_flush); the array
 * is borrowed until the next call on this encoder. */
nc_status nc_encoder_packet_references(const nc_encoder *encoder,
                                       const uint64_t **references, size_t *count);

/*
 * Optional one-frame start-up lookahead. Before the first frame, if
 * nc_encoder_wants_look_ahead sets *wants to 1 (rate control on, and a codec
 * that sizes its first key from start-up camera motion), the caller may wait
 * for frame 1, pass it to nc_encoder_look_ahead, then encode frames 0 and 1
 * in order with nc_encoder_encode as usual. This costs one frame of start-up
 * latency and lets rate control give a moving scene a smaller first key
 * (about 4 dB less first-key quality jump on pans). Skipping it is always
 * valid; the encoder does not keep the frame.
 */
nc_status nc_encoder_wants_look_ahead(const nc_encoder *encoder, uint8_t *wants);
nc_status nc_encoder_look_ahead(nc_encoder *encoder, const nc_frame *next);

/* End of the stream: the next packet still to be sent; call until size is 0. The
 * first call already gives none unless the stream has a frame of delay. */
nc_status nc_encoder_flush(nc_encoder *encoder, nc_packet *packet);

/* Code the first frame given after this call as a key frame. With a frame of
 * delay too: a frame that waits, or whose packet nc_encoder_next_packet still
 * has, comes before it. Decoding can always begin at a key frame: every packet
 * before it shows earlier frames, and none after it refers to one before it. */
nc_status nc_encoder_request_keyframe(nc_encoder *encoder);

/* Scheduled key frames are `frames` apart from now on (intra_period; at least 1),
 * counted from the last key frame, scheduled or requested. The call asks for no
 * key frame, but if `frames` have already passed the next frame is one. In
 * frames of the nominal rate: with timestamps a time, frames / rate. Rate control
 * follows. An error, and no change, for 0 or while intra refresh is on. */
nc_status nc_encoder_set_key_interval(nc_encoder *encoder, uint32_t frames);

/* Live bitrate change (also switches fixed-quantizer encoders to rate control). */
nc_status nc_encoder_set_bitrate(nc_encoder *encoder, uint32_t target_kbps, uint32_t peak_kbps);

/* Live target, peak (0 = twice the target) and buffer (ms; 0 = unchanged)
 * change from the next frame on, e.g. a new bandwidth estimate. */
nc_status nc_encoder_set_rate(nc_encoder *encoder, uint32_t target_kbps, uint32_t peak_kbps,
                              uint32_t buffer_ms);

/* For recordings: hold the quality of `quantizer` (as nc_encoder_config's),
 * whatever the content costs, up to max_kbps over any window_ms (ceiling:
 * only content that costs more at the largest quantizer goes over it). From the
 * next frame on, as often as wanted. Create the encoder with target_kbps 0;
 * nc_encoder_set_rate returns to a target rate. Not with spatial layers. */
nc_status nc_encoder_set_quality(nc_encoder *encoder, uint32_t quantizer, uint32_t max_kbps,
                                 uint32_t window_ms);

/* Receiver feedback, by nc_packet.index: decoded, or lost (the next frame
 * then recovers from the acknowledged long-term reference, or is a key). */
nc_status nc_encoder_acknowledge(nc_encoder *encoder, uint64_t index);
nc_status nc_encoder_report_loss(nc_encoder *encoder, uint64_t index);
nc_status nc_encoder_acknowledge_layer(nc_encoder *encoder, uint64_t index, uint8_t spatial_id);
nc_status nc_encoder_report_layer_loss(nc_encoder *encoder, uint64_t index, uint8_t spatial_id);

/* The quality-for-compute exchange rate of the encoder's per-section
 * choices: per cent of quality one per cent of instructions is worth.
 * Higher asks for cheaper sections (a CPU-bound caller); 0 or less returns
 * to the preset's own (its rung's front slope). Taken from the next section
 * on; no effect at a fixed quantizer. NaN, infinity and values over 100 are
 * refused with an error status and change nothing. */
nc_status nc_encoder_set_compute_weight(nc_encoder *encoder, double weight);

/* The transport's packet loss rate (0..0.5), a hint for loss-aware CBR
 * (--param rate.loss_aware=1; ignored when off). Out of range or NaN:
 * NC_ERROR_INVALID_ARGUMENT. */
nc_status nc_encoder_set_packet_loss_rate(nc_encoder *encoder, float loss_rate);

/* Upper-layer entropy-context chain (AV1, temporal layers; --param
 * layers.context_chain): restart every `sections` four-frame sections from
 * the next frame on, at once; 0 = off. Shorten it when the receiver reports
 * loss: a lost top-layer picture spoils at most the rest of its period. */
nc_status nc_encoder_set_context_chain_period(nc_encoder *encoder, uint32_t sections);

/* Resolution change from the next frame on (a key frame with new parameter
 * sets / sequence header); later frames must have the new size. */
nc_status nc_encoder_set_resolution(nc_encoder *encoder, uint32_t width, uint32_t height);

/* Untimed frames from the next one on are den/num seconds apart (frames
 * with timestamps follow their own times; a rate change needs nothing). */
nc_status nc_encoder_set_frame_rate(nc_encoder *encoder, uint32_t num, uint32_t den);

/* Intra refresh: period >= 2 frames per sweep, 0 = off. */
nc_status nc_encoder_set_intra_refresh(nc_encoder *encoder, uint32_t period);

/*
 * Decoder (our subset decoder for our own streams). Each packet gets one
 * outcome: decoded, or frozen (the picture stays the last decoded one) with
 * the reason and the frame index to pass to nc_encoder_report_loss on the
 * sending side. A frozen packet is not an API error: the call returns NC_OK.
 * H.264, HEVC and AV1 streams reveal a missing reference themselves
 * (frame_num, POC, AV1 frame ids); a caller that has the transport's
 * dependency signal (the frames a frame predicts from) passes it too.
 */
typedef struct nc_decoder nc_decoder;

typedef enum nc_decode_outcome {
    NC_DECODED = 0,                  /* a new picture */
    NC_FROZEN_MISSING_REFERENCE = 1, /* an earlier frame was lost or refused */
    NC_FROZEN_MISSING_KEY = 2,       /* no key frame decoded yet */
    NC_FROZEN_CORRUPT = 3,           /* malformed or truncated packet */
    NC_FROZEN_LIMIT = 4              /* beyond nc_decoder_set_limits */
} nc_decode_outcome;

typedef struct nc_decode_result {
    uint32_t outcome;      /* nc_decode_outcome */
    uint64_t report_index; /* frozen: the frame to report lost (the missing
                              reference if `references` named it, else this one) */
} nc_decode_result;

typedef struct nc_picture {
    const uint8_t *planes[3]; /* Y, Cb, Cr (8-bit 4:2:0); valid until the next decoder call */
    size_t strides[3];
    uint32_t width, height;
    uint64_t index; /* as given to nc_decoder_decode with its packet */
} nc_picture;

nc_status nc_decoder_create(uint32_t codec, nc_decoder **out);
void nc_decoder_destroy(nc_decoder *decoder);

/* Select the operating point (0..31 on AV1, e.g. 0..8 in L3T3; 0..2 on VP9). */
nc_status nc_decoder_set_operating_point(nc_decoder *decoder, uint8_t operating_point);

/* What the decoder may take from streams the caller does not trust; 0 = the
 * codec's own bound. */
typedef struct nc_decode_limits {
    uint64_t picture_samples; /* most luma samples of a coded picture (width x height) */
    uint64_t memory;          /* most bytes for pictures and per-block state, counted at
                                 their worst case; the pictures lent by
                                 nc_decoder_picture and fixed tables (below 8 MB)
                                 come on top */
    uint32_t kept_frames;     /* most earlier frames held while one is decoded */
} nc_decode_limits;

/* Keep to `limits` from the next packet on. A packet beyond them is
 * NC_FROZEN_LIMIT, before anything is allocated for it. */
nc_status nc_decoder_set_limits(nc_decoder *decoder, const nc_decode_limits *limits);

/*
 * Plain facts about a packet of any stream, ours or not, from its headers alone:
 * nothing is decoded. The parser remembers the parameter sets it is given (H.264
 * and HEVC parameter sets, AV1 sequence headers) and nothing else, so other
 * packets may be left out between calls. Where the headers do not say, or name
 * a parameter set not seen, the answer is "unknown", never a guess.
 */
typedef struct nc_packet_parser nc_packet_parser;

/* Whether decoding can begin at the packet. */
typedef enum nc_start {
    NC_START_NO = 0,       /* the format marks no start here; an intra picture alone is none */
    NC_START_KEY = 1,      /* yes, and every later packet decodes */
    NC_START_OPEN_GOP = 2, /* yes, but later packets with pictures shown before this one's
                              may not decode (HEVC CRA, an H.264 I picture with a recovery
                              point, an AV1 key frame shown later) */
    NC_START_UNKNOWN = 3
} nc_start;

/* Whether every later packet decodes the same without the packet. No VP9 packet
 * is known to be droppable: the next frame may use its motion vectors. */
typedef enum nc_droppable {
    NC_DROPPABLE_NO = 0, /* it leaves something later packets may use */
    NC_DROPPABLE_YES = 1,
    NC_DROPPABLE_UNKNOWN = 2
} nc_droppable;

typedef struct nc_packet_info {
    uint32_t start;         /* nc_start */
    uint32_t droppable;     /* nc_droppable */
    uint32_t width, height; /* of the picture shown, in pixels; 0 x 0: unknown or none */
} nc_packet_info;

/* `config` is the stream's configuration record (the payload of its avcC, hvcC,
 * av1C or vpcC box, or Matroska's CodecPrivate); H.264 and HEVC packets then hold
 * length-prefixed NAL units. NULL: none, and Annex B packets. */
nc_status nc_packet_parser_create(uint32_t codec, const uint8_t *config, size_t config_size,
                                  nc_packet_parser **out);
void nc_packet_parser_destroy(nc_packet_parser *parser);

/* One whole packet; NC_ERROR_FRAME when its framing is damaged. */
nc_status nc_packet_parser_parse(nc_packet_parser *parser, const uint8_t *data, size_t size,
                                 nc_packet_info *info);

/* Decode packet `index` (nc_packet.index); `references` may be NULL when
 * `reference_count` is 0. A caller without the sender's index gives any number
 * that rises in display order, such as the unwrapped RTP timestamp. */
nc_status nc_decoder_decode(nc_decoder *decoder, const uint8_t *data, size_t size,
                            uint64_t index, const uint64_t *references,
                            size_t reference_count, nc_decode_result *result);

/* nc_decoder_decode for a packet needed only for later ones: its picture is never
 * ready, and only the work that later pictures depend on is done. To fetch one
 * picture of a stored stream, start at the key before it, decode the packets
 * between so, then the picture's own with nc_decoder_decode, and call
 * nc_decoder_release. */
nc_status nc_decoder_decode_unshown(nc_decoder *decoder, const uint8_t *data, size_t size,
                                    uint64_t index, const uint64_t *references,
                                    size_t reference_count, nc_decode_result *result);

/* The picture on screen, the newest one ready; NC_ERROR_FRAME before the first. In
 * a stream without a frame of delay it is the last packet's. */
nc_status nc_decoder_picture(const nc_decoder *decoder, nc_picture *picture);

/*
 * The pictures in display order, for streams with a frame of delay (and any
 * other): after every nc_decoder_decode call this until picture->width is 0. A
 * packet may make none ready (its picture is shown after one still to come) or
 * several; those not fetched before the next decode call are gone. The stream
 * itself says whether a picture waits.
 *
 * For an even display show each picture one frame interval after its capture, all
 * through the stream: none is ready later than that unless a packet was lost
 * or dropped. When a picture is due by the caller's clock and is not ready, call
 * nc_decoder_release: what waits for the missing one becomes ready, so a loss
 * never adds to the delay. A missing picture that arrives after all is not shown.
 */
nc_status nc_decoder_next_picture(nc_decoder *decoder, nc_picture *picture);

/* The colour a stream signals, as code points of ITU-T H.273 (CICP). 2:
 * unspecified. */
typedef struct nc_colour {
    uint8_t primaries, transfer, matrix;
    uint8_t full_range; /* 1: samples use 0..255; 0: 16..235 (chroma 16..240) */
} nc_colour;

/* The colour of `picture`, one the decoder gave since its last decode call. */
nc_status nc_decoder_picture_colour(const nc_decoder *decoder, const nc_picture *picture,
                                    nc_colour *colour);

/*
 * A region of a picture at a wanted size, in the caller's memory, as I420 or RGB.
 * Making smaller filters (Lanczos-3), so that nothing aliases; a region at its own
 * size is copied. It may lie anywhere, on odd positions too, and only its samples
 * and the few around it that the filter reaches are read. Width and height scale
 * independently. Keep a scaler for many pictures: it keeps its tables and scratch
 * memory. One call at a time.
 *
 * Both calls return NC_ERROR_FRAME for a region that is empty or leaves the
 * picture, and for an output that is empty, longer than 16384 on a side or whose
 * stride is below its width; nothing is written then.
 */
typedef struct nc_scaler nc_scaler;

typedef struct nc_region {
    uint32_t x, y, width, height; /* luma samples */
} nc_region;

typedef enum nc_rgb_layout {
    NC_RGB = 0, /* 3 bytes a pixel: R, G, B */
    NC_RGBA = 1 /* 4: with an opaque alpha of 255 */
} nc_rgb_layout;

nc_status nc_scaler_create(nc_scaler **out);
void nc_scaler_destroy(nc_scaler *scaler);

/* `region` NULL: the whole picture. planes[0] holds `width` x `height` bytes,
 * planes[1] and planes[2] half as many columns and rows, rounded up. */
nc_status nc_scaler_i420(nc_scaler *scaler, const nc_picture *picture, const nc_region *region,
                         uint32_t width, uint32_t height, uint8_t *const planes[3],
                         const size_t strides[3]);

/* `colour` (NULL: nothing signalled) makes the conversion: its matrix (BT.601,
 * BT.709 or BT.2020; NC_ERROR_CONFIG for another) and range. An unspecified matrix
 * is taken as BT.709 for a picture of more than 576 rows, else as BT.601. Primaries
 * and transfer are not converted. `layout` is an nc_rgb_layout, `stride` the bytes
 * between rows. */
nc_status nc_scaler_rgb(nc_scaler *scaler, const nc_picture *picture, const nc_colour *colour,
                        const nc_region *region, uint32_t width, uint32_t height, uint32_t layout,
                        uint8_t *pixels, size_t stride);

/* Make every waiting picture ready: they are due, or the stream has ended. */
nc_status nc_decoder_release(nc_decoder *decoder);

/* Spatial layer id (0..2) of the picture currently on screen (0 on single-layer). */
nc_status nc_decoder_spatial_id(const nc_decoder *decoder, uint8_t *spatial_id);

/* ---- RTP (docs/handoff/rtp.md) ----
 * Payload formats: H.264 RFC 6184 (packetization-mode 1), HEVC RFC 7798,
 * AV1 (AOM RTP payload format, with the Dependency Descriptor header
 * extension for SVC forwarding), VP9 RFC 9628 (flexible mode). Timestamps
 * use the 90 kHz clock from nc_packet.timestamp_us. */

typedef struct nc_rtp_sender_config {
    uint32_t codec;                   /* nc_codec of the encoder */
    uint8_t payload_type;             /* RTP payload type, e.g. 96 */
    uint8_t dependency_descriptor_id; /* RFC 8285 extension id 1-14; 0 = not sent */
    uint32_t ssrc;
    uint32_t mtu;                     /* largest RTP packet; 0 = 1200 */
} nc_rtp_sender_config;

typedef struct nc_rtp_sender nc_rtp_sender;
typedef struct nc_rtp_receiver nc_rtp_receiver;

nc_status nc_rtp_sender_create(const nc_rtp_sender_config *config, nc_rtp_sender **out);
void nc_rtp_sender_destroy(nc_rtp_sender *sender);

/* Packetize the encoder's latest packet (after nc_encoder_encode,
 * nc_encoder_next_packet or nc_encoder_flush); `*count` RTP packets follow (0
 * for an empty one). With a frame of delay H.264 and HEVC RTP timestamps step
 * back, as the RTP formats require; Chrome's own WebRTC receiver does not play
 * such H.264 streams, but does play AV1 and VP9 ones (docs/handoff/rtp.md). */
nc_status nc_rtp_sender_packetize(nc_rtp_sender *sender, const nc_encoder *encoder,
                                  size_t *count);

/* RTP packet `index` (< count), valid until the next call on `sender`. */
nc_status nc_rtp_sender_packet(const nc_rtp_sender *sender, size_t index,
                               const uint8_t **data, size_t *size);

/* A receiver: `dependency_descriptor_id` 0 = not negotiated;
 * `deliver_after_loss` non-zero keeps delivering after a loss (streams that
 * repair themselves: intra refresh, LTR recovery). */
nc_status nc_rtp_receiver_create(uint32_t codec, uint8_t dependency_descriptor_id,
                                 uint8_t deliver_after_loss, nc_rtp_receiver **out);
void nc_rtp_receiver_destroy(nc_rtp_receiver *receiver);

/* One received datagram, in any order (`data` may be NULL when `size` is 0);
 * NC_ERROR_RTP: malformed, dropped. */
nc_status nc_rtp_receiver_push(nc_rtp_receiver *receiver, const uint8_t *data, size_t size);

/* End of stream: release the units held for reordering. */
nc_status nc_rtp_receiver_flush(nc_rtp_receiver *receiver);

/* The next unit for nc_decoder_decode, valid until the next call on
 * `receiver`; `*size` 0 when none is ready. `timestamp`, `keyframe` may be NULL. */
nc_status nc_rtp_receiver_pop(nc_rtp_receiver *receiver, const uint8_t **data, size_t *size,
                              uint32_t *timestamp, uint8_t *keyframe);

/* `*requested` = 1 once after decoding stopped for want of a key frame:
 * send a PLI/FIR (or call nc_encoder_request_keyframe on a local encoder). */
nc_status nc_rtp_receiver_keyframe_request(nc_rtp_receiver *receiver, uint8_t *requested);

#ifdef __cplusplus
}
#endif

#endif /* NANOCODEC_H */
