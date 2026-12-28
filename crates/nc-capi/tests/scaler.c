/*
 * nc_scaler_*: a region of a decoded picture at its own size and at others, as
 * I420 and RGB in the caller's memory, the stream's colour, and the error
 * returns. Built and run by tools/ci/capi_check.sh, once per codec.
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "nanocodec.h"

enum { WIDTH = 96, HEIGHT = 64, UNTOUCHED = 0xa5, BT709 = 1 };

static int failures = 0;

static void expect(int right, const char *what) {
    if (!right) {
        printf("%s; ", what);
        failures++;
    }
}

int main(int argc, char **argv) {
    static const char *const names[] = {"h264", "hevc", "av1", "vp9"};
    static uint8_t luma[WIDTH * HEIGHT], cb[WIDTH * HEIGHT / 4], cr[WIDTH * HEIGHT / 4];
    uint32_t codec = 0;
    while (codec < 4 && (argc < 2 || strcmp(argv[1], names[codec]) != 0)) {
        codec++;
    }
    nc_encoder_config config;
    nc_encoder *encoder = NULL;
    nc_decoder *decoder = NULL;
    nc_scaler *scaler = NULL;
    if (codec == 4 || nc_encoder_config_default(&config, codec, WIDTH, HEIGHT) != NC_OK) {
        printf("usage: scaler h264|hevc|av1|vp9\n");
        return 1;
    }
    config.colour[0] = config.colour[1] = config.colour[2] = BT709;
    config.full_range = 1;
    if (nc_encoder_create(&config, NULL, 0, &encoder) != NC_OK ||
        nc_decoder_create(codec, &decoder) != NC_OK || nc_scaler_create(&scaler) != NC_OK) {
        printf("creation failed\n");
        return 1;
    }
    /* Left half red, right half white, in full-range BT.709. */
    for (size_t at = 0; at < sizeof luma; at++) {
        luma[at] = at % WIDTH < WIDTH / 2 ? 54 : 255;
    }
    for (size_t at = 0; at < sizeof cb; at++) {
        int red = at % (WIDTH / 2) < WIDTH / 4;
        cb[at] = red ? 99 : 128;
        cr[at] = red ? 255 : 128;
    }
    nc_frame frame = {0};
    frame.format = NC_FORMAT_I420;
    frame.planes[0] = luma;
    frame.planes[1] = cb;
    frame.planes[2] = cr;
    frame.strides[0] = WIDTH;
    frame.strides[1] = frame.strides[2] = WIDTH / 2;
    nc_packet packet;
    nc_decode_result result;
    nc_picture picture;
    nc_colour colour;
    if (nc_encoder_encode(encoder, &frame, &packet) != NC_OK ||
        nc_decoder_decode(decoder, packet.data, packet.size, packet.index, NULL, 0, &result) !=
            NC_OK ||
        nc_decoder_picture(decoder, &picture) != NC_OK ||
        nc_decoder_picture_colour(decoder, &picture, &colour) != NC_OK) {
        printf("encode or decode failed\n");
        return 1;
    }
    expect(colour.full_range == 1, "range");
    /* VP9 has no code point for the primaries and transfer alone. */
    expect(colour.matrix == BT709, "matrix");

    /* At its own size: the picture's samples. */
    enum { X = 10, Y = 6, W = 40, H = 30, GAP = 3 };
    static uint8_t out[3][(W + GAP) * H];
    memset(out, UNTOUCHED, sizeof out);
    const nc_region region = {X, Y, W, H};
    uint8_t *const planes[3] = {out[0], out[1], out[2]};
    const size_t strides[3] = {W + GAP, W + GAP, W + GAP};
    expect(nc_scaler_i420(scaler, &picture, &region, W, H, planes, strides) == NC_OK, "i420");
    for (int plane = 0; plane < 3; plane++) {
        size_t half = plane ? 2 : 1;
        for (size_t y = 0; y < H / half; y++) {
            const uint8_t *row = out[plane] + y * (W + GAP);
            const uint8_t *source =
                picture.planes[plane] + (Y / half + y) * picture.strides[plane] + X / half;
            expect(memcmp(row, source, W / half) == 0 && row[W / half] == UNTOUCHED, "samples");
        }
    }

    /* An eighth of the size, as RGB with the stream's colour. */
    enum { SMALL_W = WIDTH / 8, SMALL_H = HEIGHT / 8 };
    static uint8_t rgb[4 * SMALL_W * SMALL_H];
    expect(nc_scaler_rgb(scaler, &picture, &colour, NULL, SMALL_W, SMALL_H, NC_RGB, rgb,
                         3 * SMALL_W) == NC_OK, "rgb");
    const uint8_t *red = rgb + 3 * (SMALL_W * 3 + 1), *white = red + 3 * (SMALL_W - 3);
    expect(red[0] > 230 && red[1] < 25 && red[2] < 25, "red");
    expect(white[0] > 230 && white[1] > 230 && white[2] > 230, "white");
    expect(nc_scaler_rgb(scaler, &picture, NULL, NULL, SMALL_W, SMALL_H, NC_RGBA, rgb,
                         4 * SMALL_W) == NC_OK && rgb[3] == 255, "rgba");

    const nc_region outside = {WIDTH - 8, 0, 9, 8}, far = {UINT32_MAX, 0, 2, 2};
    const nc_colour identity = {1, 13, 0, 1};
    const size_t narrow[3] = {W - 1, W, W};
    expect(nc_scaler_rgb(scaler, &picture, &colour, &outside, 8, 8, NC_RGB, rgb, 24) ==
               NC_ERROR_FRAME, "region outside");
    expect(nc_scaler_rgb(scaler, &picture, &colour, &far, 8, 8, NC_RGB, rgb, 24) ==
               NC_ERROR_FRAME, "region far outside");
    expect(nc_scaler_rgb(scaler, &picture, &colour, NULL, 0, 8, NC_RGB, rgb, 24) ==
               NC_ERROR_FRAME, "empty output");
    expect(nc_scaler_rgb(scaler, &picture, &colour, NULL, UINT32_MAX, UINT32_MAX, NC_RGB, rgb,
                         SIZE_MAX) == NC_ERROR_FRAME, "huge output");
    expect(nc_scaler_rgb(scaler, &picture, &identity, NULL, 8, 8, NC_RGB, rgb, 24) ==
               NC_ERROR_CONFIG, "identity matrix");
    expect(nc_scaler_rgb(scaler, &picture, &colour, NULL, 8, 8, 2, rgb, 24) ==
               NC_ERROR_INVALID_ARGUMENT, "layout");
    expect(nc_scaler_rgb(scaler, &picture, &colour, NULL, 8, 8, NC_RGB, NULL, 24) ==
               NC_ERROR_INVALID_ARGUMENT, "null pixels");
    expect(nc_scaler_i420(scaler, &picture, &region, W, H, planes, narrow) == NC_ERROR_FRAME,
           "narrow stride");
    expect(nc_scaler_i420(scaler, NULL, &region, W, H, planes, strides) ==
               NC_ERROR_INVALID_ARGUMENT, "null picture");
    picture.index += 1;
    expect(nc_decoder_picture_colour(decoder, &picture, &colour) == NC_ERROR_FRAME,
           "colour of an unknown picture");

    nc_scaler_destroy(scaler);
    nc_scaler_destroy(NULL);
    nc_decoder_destroy(decoder);
    nc_encoder_destroy(encoder);
    printf(failures ? "wrong\n" : "regions as I420 and RGB, and refusals\n");
    return failures != 0;
}
