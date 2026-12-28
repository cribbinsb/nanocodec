/*
 * nc_decoder_decode_unshown: the last picture of a stream, fetched past packets
 * that are not shown, is the one a full decode gives. Built and run by
 * tools/ci/capi_check.sh, once per codec.
 */
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "nanocodec.h"

enum { WIDTH = 96, HEIGHT = 64, FRAMES = 6 };

/* Whether both pictures show the same frame with the same samples. */
static int same(const nc_picture *a, const nc_picture *b) {
    if (a->index != b->index || a->width != b->width || a->height != b->height) {
        return 0;
    }
    for (int plane = 0; plane < 3; plane++) {
        size_t width = plane ? (a->width + 1) / 2 : a->width;
        size_t height = plane ? (a->height + 1) / 2 : a->height;
        for (size_t y = 0; y < height; y++) {
            if (memcmp(a->planes[plane] + y * a->strides[plane],
                       b->planes[plane] + y * b->strides[plane], width) != 0) {
                return 0;
            }
        }
    }
    return 1;
}

int main(int argc, char **argv) {
    static const char *const names[] = {"h264", "hevc", "av1", "vp9"};
    static uint8_t luma[WIDTH * HEIGHT], chroma[WIDTH * HEIGHT / 4];
    uint32_t codec = 0;
    while (codec < 4 && (argc < 2 || strcmp(argv[1], names[codec]) != 0)) {
        codec++;
    }
    nc_encoder_config config;
    nc_encoder *encoder = NULL;
    nc_decoder *full = NULL, *fetch = NULL;
    if (codec == 4 || nc_encoder_config_default(&config, codec, WIDTH, HEIGHT) != NC_OK ||
        nc_encoder_create(&config, NULL, 0, &encoder) != NC_OK ||
        nc_decoder_create(codec, &full) != NC_OK || nc_decoder_create(codec, &fetch) != NC_OK) {
        printf("usage: unshown h264|hevc|av1|vp9, or creation failed\n");
        return 1;
    }
    memset(chroma, 128, sizeof chroma);
    for (int i = 0; i < FRAMES; i++) {
        for (size_t at = 0; at < sizeof luma; at++) {
            luma[at] = (uint8_t)(at * 7 + (size_t)i * 3);
        }
        nc_frame frame = {0};
        frame.format = NC_FORMAT_I420;
        frame.planes[0] = luma;
        frame.planes[1] = frame.planes[2] = chroma;
        frame.strides[0] = WIDTH;
        frame.strides[1] = frame.strides[2] = WIDTH / 2;
        nc_packet packet;
        nc_decode_result result;
        nc_picture picture;
        if (nc_encoder_encode(encoder, &frame, &packet) != NC_OK ||
            nc_decoder_decode(full, packet.data, packet.size, packet.index, NULL, 0, &result) !=
                NC_OK ||
            result.outcome != NC_DECODED) {
            printf("frame %d: encode or decode failed\n", i);
            return 1;
        }
        int wanted = i == FRAMES - 1;
        nc_status status =
            wanted ? nc_decoder_decode(fetch, packet.data, packet.size, packet.index, NULL, 0,
                                       &result)
                   : nc_decoder_decode_unshown(fetch, packet.data, packet.size, packet.index, NULL,
                                               0, &result);
        if (status != NC_OK || result.outcome != NC_DECODED) {
            printf("frame %d: status %d outcome %u\n", i, (int)status, (unsigned)result.outcome);
            return 1;
        }
        if (!wanted && (nc_decoder_next_picture(fetch, &picture) != NC_OK || picture.width != 0)) {
            printf("frame %d: a picture not shown came out\n", i);
            return 1;
        }
    }
    nc_picture want, got;
    if (nc_decoder_picture(full, &want) != NC_OK || nc_decoder_picture(fetch, &got) != NC_OK ||
        !same(&want, &got)) {
        printf("the picture fetched differs\n");
        return 1;
    }
    nc_decoder_destroy(fetch);
    nc_decoder_destroy(full);
    nc_encoder_destroy(encoder);
    printf("the picture fetched is the full decode's\n");
    return 0;
}
