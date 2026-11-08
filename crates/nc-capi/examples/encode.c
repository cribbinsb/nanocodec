/*
 * Encode a raw NV12 or I420 file with the nanocodec C API.
 *
 *   encode CODEC FORMAT WIDTH HEIGHT FRAMES KBPS IN OUT
 *
 * CODEC: h264 | hevc | av1; FORMAT: nv12 | i420; KBPS 0 = fixed quantizer.
 * Writes the packets back to back (Annex-B for H.264/HEVC, raw OBUs for
 * AV1) and stamps frames at 30 fps. A live application would also call
 * nc_encoder_request_keyframe, nc_encoder_set_bitrate and
 * nc_encoder_set_intra_refresh between frames.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "nanocodec.h"

static int fail(const char *what, nc_status status) {
    fprintf(stderr, "%s failed: %d\n", what, (int)status);
    return 1;
}

int main(int argc, char **argv) {
    if (argc != 9) {
        fprintf(stderr, "usage: encode h264|hevc|av1 nv12|i420 W H FRAMES KBPS IN OUT\n");
        return 2;
    }
    uint32_t codec = strcmp(argv[1], "av1") == 0    ? NC_CODEC_AV1
                     : strcmp(argv[1], "hevc") == 0 ? NC_CODEC_HEVC
                                                    : NC_CODEC_H264;
    int nv12 = strcmp(argv[2], "nv12") == 0;
    uint32_t width = (uint32_t)atoi(argv[3]), height = (uint32_t)atoi(argv[4]);
    int frames = atoi(argv[5]);
    uint32_t kbps = (uint32_t)atoi(argv[6]);

    nc_encoder_config config;
    nc_status status = nc_encoder_config_default(&config, codec, width, height);
    if (status != NC_OK) return fail("config", status);
    config.target_kbps = kbps;

    nc_encoder *encoder = NULL;
    if ((status = nc_encoder_create(&config, NULL, 0, &encoder)) != NC_OK)
        return fail("create", status);

    FILE *in = fopen(argv[7], "rb"), *out = fopen(argv[8], "wb");
    if (!in || !out) return 1;
    size_t luma = (size_t)width * height, chroma = luma / 4;
    uint8_t *buffer = malloc(luma + 2 * chroma);

    for (int i = 0; i < frames; i++) {
        if (fread(buffer, 1, luma + 2 * chroma, in) != luma + 2 * chroma) break;
        nc_frame frame = {0};
        frame.format = nv12 ? NC_FORMAT_NV12 : NC_FORMAT_I420;
        frame.planes[0] = buffer;
        frame.strides[0] = width;
        frame.planes[1] = buffer + luma;
        frame.strides[1] = nv12 ? width : width / 2;
        frame.planes[2] = buffer + luma + chroma;
        frame.strides[2] = width / 2;
        frame.timestamp_us = (int64_t)i * 1000000 / 30;
        frame.has_timestamp = 1;

        nc_packet packet;
        if ((status = nc_encoder_encode(encoder, &frame, &packet)) != NC_OK)
            return fail("encode", status);
        if (packet.size > 0) fwrite(packet.data, 1, packet.size, out);
    }
    nc_packet tail;
    nc_encoder_flush(encoder, &tail);
    nc_encoder_destroy(encoder);
    free(buffer);
    fclose(in);
    fclose(out);
    return 0;
}
