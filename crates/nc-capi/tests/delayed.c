/*
 * A frame of delay (B frames) through the C API, by a player with a clock.
 *
 *   delayed CODEC CASE LINK STREAM SHOWN
 *
 * CODEC: h264 | hevc | av1 | vp9. CASE: plain | layers (two temporal layers) |
 * still (ten pictures that move, ten repeats, and so on) | keys (requested ones) | drops (a bitrate too low for
 * the content, frames dropped) | resize (a smaller size from one frame on, and back
 * later) | refresh (intra refresh) | feedback (every packet acknowledged, and the
 * long-term reference repairs a loss without a key) | spatial (two spatial layers;
 * AV1 and VP9). LINK: direct | rtp | shuffled
 * (RTP packets of neighbouring units swapped) | loss (one packet in 211 lost) |
 * lost40, lost41, ... (direct, that packet never arrives and is reported; with
 * "feedback").
 *
 * The packets go to a decoder as soon as they exist, and the picture captured at
 * frame i - 1 must be ready once frame i has been encoded: one interval of delay,
 * always. Only after a dropped frame or a lost packet may the clock have to
 * release it. STREAM gets the packets (IVF for AV1 and VP9), SHOWN the
 * pictures in the order they were shown; tools/ci/capi_check.sh compares
 * SHOWN with ffmpeg's decode of STREAM.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "nanocodec.h"

enum { WIDTH = 322, HEIGHT = 178, FRAMES = 120, STEP = 3000, MAX_HELD = 4096,
       /* the datagrams lost: this one, then one every so many */
       FIRST_LOSS = 40, LOSS_PERIOD = 211,
       /* "resize": the frames of the smaller size */
       SMALL_WIDTH = 162, SMALL_HEIGHT = 90, SMALL_FROM = 31, SMALL_TO = 70,
       /* "keys": from this frame on, scheduled ones this far apart too */
       KEY_INTERVAL_FROM = 60, KEY_INTERVAL = 4,
       /* "feedback": frames from a packet to the news of its loss, and the most
        * pictures a loss may cost */
       REPORT_DELAY = 2, MAX_MISSING = 8 };

#define CHECK(ok)                                                                 \
    do {                                                                          \
        if (!(ok)) {                                                              \
            fprintf(stderr, "%s:%d: frame %d: %s\n", __FILE__, __LINE__, now, #ok); \
            exit(1);                                                              \
        }                                                                         \
    } while (0)

static int now;            /* the frame being encoded */
static int sent[FRAMES];   /* frame i was sent as a picture of its own */
static int shown_count, released, last_shown = -1, frozen;
static FILE *stream, *shown;
static nc_decoder *decoder;
static nc_encoder *encoder;
static nc_rtp_sender *sender;
static nc_rtp_receiver *receiver;
static int ivf, shuffled, lossy, datagrams, lost;
static int width = WIDTH, height = HEIGHT, small_shown;
static int spatial, two_layers; /* "spatial", and its packets with both layers */
static int lost_packet = -1, packets, key_packets, reported = -1;
static uint64_t lost_index;
static int frame_of_index[2 * FRAMES]; /* by nc_packet.index */

/* A fixed texture that pans two columns and one row a frame. */
static void draw(uint8_t *planes, int t) {
    for (int row = 0; row < height; row++)
        for (int col = 0; col < width; col++) {
            uint32_t x = (uint32_t)(col + 2 * t), y = (uint32_t)(row + t);
            uint32_t noise = (x * 7919u + y * 104729u) * 2654435761u >> 27;
            planes[row * width + col] = (uint8_t)((((x * 7u) ^ (y * 5u)) & 127u) + 48u + noise);
        }
    memset(planes + width * height, 128, (size_t)(width * height / 2));
}

static void put_le(uint8_t *at, uint64_t value, int bytes) {
    for (int i = 0; i < bytes; i++) at[i] = (uint8_t)(value >> (8 * i));
}

static void write_header(const char *fourcc) {
    uint8_t header[32] = "DKIF";
    put_le(header + 6, 32, 2);
    memcpy(header + 8, fourcc, 4);
    put_le(header + 12, WIDTH, 2);
    put_le(header + 14, HEIGHT, 2);
    put_le(header + 16, 30, 4);
    put_le(header + 20, 1, 4);
    fwrite(header, 1, sizeof header, stream);
}

/* The pictures the decoder has ready, labelled with their RTP timestamps. */
static void take_pictures(void) {
    nc_picture picture;
    for (;;) {
        CHECK(nc_decoder_next_picture(decoder, &picture) == NC_OK);
        if (picture.width == 0) return;
        int frame = (int)((picture.index + STEP / 2) / STEP); /* 2999 is frame 1 */
        CHECK(frame > last_shown && frame < now + 1);
        last_shown = frame;
        shown_count++;
        small_shown += picture.width == SMALL_WIDTH;
        /* Its own size: at a very low rate the encoder may lower the resolution. */
        for (int p = 0; p < 3; p++) {
            uint32_t half = p > 0, columns = (picture.width + half) >> half;
            for (uint32_t row = 0; row < (picture.height + half) >> half; row++)
                fwrite(picture.planes[p] + row * picture.strides[p], 1, columns, shown);
        }
    }
}

static nc_decode_result decode_with(const uint8_t *data, size_t size, uint64_t index,
                                    const uint64_t *references, size_t count) {
    nc_decode_result result;
    CHECK(nc_decoder_decode(decoder, data, size, index, references, count, &result) == NC_OK);
    if (result.outcome != NC_DECODED) frozen++;
    CHECK(lossy || lost > 0 || result.outcome == NC_DECODED);
    take_pictures();
    return result;
}

static void decode(const uint8_t *data, size_t size, uint64_t index) {
    decode_with(data, size, index, NULL, 0);
}

/* "feedback": the packet of `frame` arrives and is acknowledged, or is the one lost. */
static void deliver_or_lose(const nc_packet *packet, int frame) {
    const uint64_t *names;
    uint64_t references[8];
    size_t count;
    CHECK(packet->index < 2 * FRAMES);
    frame_of_index[packet->index] = frame;
    CHECK(nc_encoder_packet_references(encoder, &names, &count) == NC_OK && count <= 8);
    for (size_t i = 0; i < count; i++)
        references[i] = (uint64_t)frame_of_index[names[i]] * STEP;
    if (packets == lost_packet) {
        lost++;
        lost_index = packet->index;
        reported = now + REPORT_DELAY;
        return;
    }
    uint64_t index = packet->index;
    nc_decode_result result = decode_with(packet->data, packet->size, (uint64_t)frame * STEP,
                                          references, count);
    if (result.outcome == NC_DECODED) CHECK(nc_encoder_acknowledge(encoder, index) == NC_OK);
}

static void receive(const uint8_t *datagram, size_t size) {
    if (lossy && datagrams++ % LOSS_PERIOD == FIRST_LOSS)
        lost++;
    else
        CHECK(nc_rtp_receiver_push(receiver, datagram, size) == NC_OK);
}

static void take_units(void) {
    const uint8_t *data;
    size_t size;
    uint32_t timestamp;
    for (;;) {
        CHECK(nc_rtp_receiver_pop(receiver, &data, &size, &timestamp, NULL) == NC_OK);
        if (size == 0) return;
        decode(data, size, timestamp);
    }
}

/* The RTP packets of the encoder's packet, the first of them after the rest. */
static void send_rtp(void) {
    static uint8_t held[MAX_HELD];
    size_t count, held_size = 0;
    CHECK(nc_rtp_sender_packetize(sender, encoder, &count) == NC_OK && count > 0);
    for (size_t k = 0; k < count; k++) {
        const uint8_t *datagram;
        size_t size;
        CHECK(nc_rtp_sender_packet(sender, k, &datagram, &size) == NC_OK && size <= MAX_HELD);
        if (shuffled && k == 0 && count > 1 && last_shown >= 0) {
            memcpy(held, datagram, size);
            held_size = size;
        } else {
            receive(datagram, size);
        }
    }
    if (held_size) receive(held, held_size);
    take_units();
}

static void send(const nc_packet *packet) {
    int frame = (int)((packet->timestamp_us * 9 / 100 + STEP / 2) / STEP);
    sent[frame] = 1;
    /* A frame before `now` whose packet has not come by the end of its call was
     * dropped or held: its timestamp never comes later. */
    CHECK(frame >= now - 1);
    if (ivf) {
        uint8_t header[12];
        put_le(header, packet->size, 4);
        put_le(header + 4, (uint64_t)frame, 8);
        fwrite(header, 1, sizeof header, stream);
    }
    fwrite(packet->data, 1, packet->size, stream);
    key_packets += packet->keyframe;
    if (spatial) {
        const nc_layer_frame *layers;
        size_t count;
        CHECK(nc_encoder_packet_layers(encoder, &layers, &count) == NC_OK && count <= 2);
        two_layers += count == 2;
    }
    if (sender)
        send_rtp();
    else if (lost_packet >= 0)
        deliver_or_lose(packet, frame);
    else
        decode(packet->data, packet->size, (uint64_t)frame * STEP);
}

/* Frame `due` is due: it is on screen unless it was never sent or is lost. */
static void show(int due, int gaps) {
    if (!sent[due] || last_shown >= due) return;
    CHECK(gaps);
    CHECK(nc_decoder_release(decoder) == NC_OK);
    released++;
    take_pictures();
    CHECK(lossy || lost > 0 || last_shown == due);
}

int main(int argc, char **argv) {
    if (argc != 6) return 2;
    const char *name = argv[1], *test = argv[2], *link = argv[3];
    uint32_t codec = !strcmp(name, "hevc")  ? NC_CODEC_HEVC
                     : !strcmp(name, "av1") ? NC_CODEC_AV1
                     : !strcmp(name, "vp9") ? NC_CODEC_VP9
                                            : NC_CODEC_H264;
    int still = !strcmp(test, "still"), keys = !strcmp(test, "keys");
    int drops = !strcmp(test, "drops"), resize = !strcmp(test, "resize");
    int refresh = !strcmp(test, "refresh"), feedback = !strcmp(test, "feedback");
    spatial = !strcmp(test, "spatial");
    ivf = codec == NC_CODEC_AV1 || codec == NC_CODEC_VP9;
    shuffled = !strcmp(link, "shuffled");
    lossy = !strcmp(link, "loss");
    if (!strncmp(link, "lost", 4)) lost_packet = atoi(link + 4);
    stream = fopen(argv[4], "wb");
    shown = fopen(argv[5], "wb");
    CHECK(stream && shown);
    if (ivf) write_header(codec == NC_CODEC_AV1 ? "AV01" : "VP90");

    nc_encoder_config config;
    /* Pairs throughout, but for "keys", where the encoder chooses; AV1 and VP9 signal
     * no pairs in two layers. */
    int layers = !strcmp(test, "layers"), choose = keys || (layers && ivf);
    const nc_param delay[] = {{"structure.delay_frames", 1},
                              {"structure.pattern", choose ? 0 : layers ? 5 : 4},
                              {"spatial.layers", 2}};
    CHECK(nc_encoder_config_default(&config, codec, WIDTH, HEIGHT) == NC_OK);
    config.temporal_layers = layers ? 2 : 1;
    config.intra_period = lossy ? 20 : 300;
    if (drops) {
        /* About 20 bytes a picture: every codec drops some and still codes some pairs whole (at
         * 3 kbit/s AV1 drops the picture between the anchors of every pair). */
        config.target_kbps = 5;
        config.buffer_ms = 300;
        config.frame_drop = 1;
    }
    if (feedback) config.ltr_interval = 8;
    if (refresh) config.intra_refresh_period = 30;
    CHECK(nc_encoder_create(&config, delay, spatial ? 3 : 2, &encoder) == NC_OK);
    CHECK(nc_decoder_create(codec, &decoder) == NC_OK);
    if (strcmp(link, "direct") && lost_packet < 0) {
        uint8_t descriptor = codec == NC_CODEC_AV1 ? 1 : 0;
        nc_rtp_sender_config rtp = {codec, 96, descriptor, 7, 1200};
        CHECK(nc_rtp_sender_create(&rtp, &sender) == NC_OK);
        CHECK(nc_rtp_receiver_create(codec, descriptor, 0, &receiver) == NC_OK);
    }

    static uint8_t planes[WIDTH * HEIGHT * 3 / 2];
    int waited = 0, twice = 0;
    nc_packet packet;
    for (now = 0; now < FRAMES; now++) {
        if (now == reported) CHECK(nc_encoder_report_loss(encoder, lost_index) == NC_OK);
        if (resize && (now == SMALL_FROM || now == SMALL_TO)) {
            width = now == SMALL_FROM ? SMALL_WIDTH : WIDTH;
            height = now == SMALL_FROM ? SMALL_HEIGHT : HEIGHT;
            CHECK(nc_encoder_set_resolution(encoder, (uint32_t)width, (uint32_t)height) == NC_OK);
        }
        draw(planes, still && now % 20 >= 10 ? now - now % 10 : now);
        if (keys && now % 11 == 5) CHECK(nc_encoder_request_keyframe(encoder) == NC_OK);
        if (keys && now == KEY_INTERVAL_FROM) {
            CHECK(nc_encoder_set_key_interval(encoder, 0) != NC_OK);
            CHECK(nc_encoder_set_key_interval(encoder, KEY_INTERVAL) == NC_OK);
        }
        nc_frame frame = {0};
        frame.format = NC_FORMAT_NV12;
        frame.planes[0] = planes;
        frame.planes[1] = planes + width * height;
        frame.strides[0] = frame.strides[1] = (size_t)width;
        frame.timestamp_us = (int64_t)now * 100000 / 3;
        frame.has_timestamp = 1;
        CHECK(nc_encoder_encode(encoder, &frame, &packet) == NC_OK);
        int given = 0;
        while (packet.size > 0) {
            given++;
            send(&packet);
            packets++;
            CHECK(nc_encoder_next_packet(encoder, &packet) == NC_OK);
        }
        waited += given == 0;
        twice += given == 2;
        CHECK(given <= 2);
        /* In a shuffled or lossy link a unit is complete with the next one's first
         * packets, so nothing about time is asked of it. Nor at the start of any
         * RTP stream: where it begins is certain only once a second unit is there. */
        if (now > (receiver ? 1 : 0) && !shuffled && !lossy) show(now - 1, drops || lost > 0);
    }
    for (;;) {
        CHECK(nc_encoder_flush(encoder, &packet) == NC_OK);
        if (packet.size == 0) break;
        send(&packet);
        packets++;
    }
    if (receiver) {
        CHECK(nc_rtp_receiver_flush(receiver) == NC_OK);
        take_units();
    }
    CHECK(nc_decoder_release(decoder) == NC_OK);
    take_pictures();
    CHECK(lossy || lost > 0 || shown_count == packets);
    CHECK(!resize || (key_packets > 2 && small_shown > (SMALL_TO - SMALL_FROM) / 2));
    CHECK(!(refresh || feedback) || lossy || key_packets == 1);
    /* The loss happened and was repaired: the last pictures are shown. */
    CHECK(lost_packet < 0 || (lost == 1 && reported < FRAMES && last_shown == FRAMES - 1));
    CHECK(lost_packet < 0 || shown_count >= packets - MAX_MISSING);
    CHECK(!drops || packets < FRAMES);
    CHECK(!spatial || two_layers == packets);
    CHECK(waited > 0 && (twice > 0 || choose));
    CHECK(!lossy || lost > 0);
    CHECK(!lossy || shown_count > FRAMES / 4);
    fclose(stream);
    fclose(shown);
    nc_rtp_receiver_destroy(receiver);
    nc_rtp_sender_destroy(sender);
    nc_decoder_destroy(decoder);
    nc_encoder_destroy(encoder);
    printf("%d packets, %d keys, %d shown, %d frames gave two, %d released, %d frozen, %d lost\n",
           packets, key_packets, shown_count, twice, released, frozen, lost);
    return 0;
}
