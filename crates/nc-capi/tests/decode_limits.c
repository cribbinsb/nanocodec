/*
 * nc_decoder_set_limits: a packet beyond the picture size, memory or kept
 * frames is NC_FROZEN_LIMIT, and the same decoder takes the stream once the
 * limits are lifted. Built and run by tools/ci/capi_check.sh, once per codec.
 */
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "nanocodec.h"

enum { WIDTH = 64, HEIGHT = 64, FRAMES = 2, MAX_PACKET = 1 << 16 };

static uint8_t packets[FRAMES][MAX_PACKET];
static size_t sizes[FRAMES];

static int encode(uint32_t codec) {
    static uint8_t luma[WIDTH * HEIGHT], chroma[WIDTH * HEIGHT / 4];
    memset(chroma, 128, sizeof chroma);
    nc_encoder_config config;
    nc_encoder *encoder = NULL;
    if (nc_encoder_config_default(&config, codec, WIDTH, HEIGHT) != NC_OK ||
        nc_encoder_create(&config, NULL, 0, &encoder) != NC_OK) {
        return 0;
    }
    int done = 0;
    for (; done < FRAMES; done++) {
        for (size_t i = 0; i < sizeof luma; i++) {
            luma[i] = (uint8_t)(i * 7 + (size_t)done * 3);
        }
        nc_frame frame = {0};
        frame.format = NC_FORMAT_I420;
        frame.planes[0] = luma;
        frame.planes[1] = frame.planes[2] = chroma;
        frame.strides[0] = WIDTH;
        frame.strides[1] = frame.strides[2] = WIDTH / 2;
        nc_packet packet;
        if (nc_encoder_encode(encoder, &frame, &packet) != NC_OK || packet.size == 0 ||
            packet.size > MAX_PACKET) {
            break;
        }
        memcpy(packets[done], packet.data, packet.size);
        sizes[done] = packet.size;
    }
    nc_encoder_destroy(encoder);
    return done == FRAMES;
}

/* The first `count` packets under `limits`: the last one's outcome is `want`,
 * the earlier ones' decoded. */
static int expect(const char *what, nc_decoder *decoder, nc_decode_limits limits, int count,
                  uint32_t want) {
    if (nc_decoder_set_limits(decoder, &limits) != NC_OK) {
        printf("%s: nc_decoder_set_limits failed\n", what);
        return 1;
    }
    for (int i = 0; i < count; i++) {
        nc_decode_result result;
        uint32_t expected = i + 1 == count ? want : (uint32_t)NC_DECODED;
        if (nc_decoder_decode(decoder, packets[i], sizes[i], (uint64_t)i, NULL, 0, &result) !=
                NC_OK ||
            result.outcome != expected) {
            printf("%s: packet %d not %u\n", what, i, (unsigned)expected);
            return 1;
        }
    }
    return 0;
}

int main(int argc, char **argv) {
    static const char *const names[] = {"h264", "hevc", "av1", "vp9"};
    uint32_t codec = 0;
    while (codec < 4 && (argc < 2 || strcmp(argv[1], names[codec]) != 0)) {
        codec++;
    }
    nc_decoder *decoder = NULL;
    if (codec == 4 || !encode(codec) || nc_decoder_create(codec, &decoder) != NC_OK) {
        printf("usage: decode_limits h264|hevc|av1|vp9, or the encoder failed\n");
        return 1;
    }
    nc_decode_limits none = {0}, small = {0}, exact = {0}, tight = {0};
    small.picture_samples = WIDTH * HEIGHT - 1;
    exact.picture_samples = WIDTH * HEIGHT;
    exact.kept_frames = 1;
    tight.memory = WIDTH * HEIGHT;
    int failures = 0;
    failures += expect("picture size", decoder, small, 1, NC_FROZEN_LIMIT);
    failures += expect("memory", decoder, tight, 1, NC_FROZEN_LIMIT);
    failures += expect("exact limits", decoder, exact, FRAMES, NC_DECODED);
    failures += expect("no limits", decoder, none, FRAMES, NC_DECODED);
    if (nc_decoder_set_limits(decoder, NULL) != NC_ERROR_INVALID_ARGUMENT ||
        nc_decoder_set_limits(NULL, &none) != NC_ERROR_INVALID_ARGUMENT) {
        printf("a null pointer was taken\n");
        failures++;
    }
    nc_decoder_destroy(decoder);
    if (failures) {
        return 1;
    }
    printf("packets beyond the limits are refused, the others decode\n");
    return 0;
}
