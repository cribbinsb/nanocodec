/*
 * nc_packet_parser_*: which packets of an encoded stream decoding can begin at,
 * their size, and the error returns. Built and run by tools/ci/capi_check.sh,
 * once per codec.
 */
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "nanocodec.h"

enum { WIDTH = 98, HEIGHT = 66, FRAMES = 3 };

int main(int argc, char **argv) {
    static const char *const names[] = {"h264", "hevc", "av1", "vp9"};
    static uint8_t luma[WIDTH * HEIGHT], chroma[WIDTH * HEIGHT / 4];
    uint32_t codec = 0;
    while (codec < 4 && (argc < 2 || strcmp(argv[1], names[codec]) != 0)) {
        codec++;
    }
    nc_encoder_config config;
    nc_encoder *encoder = NULL;
    nc_packet_parser *parser = NULL;
    if (codec == 4 || nc_encoder_config_default(&config, codec, WIDTH, HEIGHT) != NC_OK ||
        nc_encoder_create(&config, NULL, 0, &encoder) != NC_OK ||
        nc_packet_parser_create(codec, NULL, 0, &parser) != NC_OK) {
        printf("usage: packet_facts h264|hevc|av1|vp9, or creation failed\n");
        return 1;
    }
    memset(chroma, 128, sizeof chroma);
    int failures = 0;
    nc_packet_info info;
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
        if (nc_encoder_encode(encoder, &frame, &packet) != NC_OK ||
            nc_packet_parser_parse(parser, packet.data, packet.size, &info) != NC_OK) {
            printf("frame %d: encode or parse failed\n", i);
            return 1;
        }
        /* The size of a VP9 inter frame is its reference's. */
        int sized = info.width == WIDTH && info.height == HEIGHT;
        int unsized = info.width == 0 && info.height == 0 && codec == NC_CODEC_VP9 && i > 0;
        if (info.start != (i == 0 ? NC_START_KEY : NC_START_NO) || !(sized || unsized) ||
            (i == 0 && info.droppable != NC_DROPPABLE_NO)) {
            printf("frame %d: start %u droppable %u %ux%u\n", i, (unsigned)info.start,
                   (unsigned)info.droppable, (unsigned)info.width, (unsigned)info.height);
            failures++;
        }
    }
    static const uint8_t bad_record[] = {0};
    nc_packet_parser *none = NULL;
    if (nc_packet_parser_create(99, NULL, 0, &none) != NC_ERROR_INVALID_ARGUMENT ||
        nc_packet_parser_create(codec, NULL, 0, NULL) != NC_ERROR_INVALID_ARGUMENT ||
        (codec != NC_CODEC_VP9 && nc_packet_parser_create(codec, bad_record, sizeof bad_record,
                                                          &none) != NC_ERROR_INVALID_ARGUMENT) ||
        nc_packet_parser_parse(parser, NULL, 1, &info) != NC_ERROR_INVALID_ARGUMENT ||
        nc_packet_parser_parse(NULL, luma, 1, &info) != NC_ERROR_INVALID_ARGUMENT) {
        printf("an invalid argument was taken\n");
        failures++;
    }
    nc_packet_parser_destroy(none);
    nc_packet_parser_destroy(parser);
    nc_encoder_destroy(encoder);
    if (failures) {
        return 1;
    }
    printf("starts and sizes are those of the stream\n");
    return 0;
}
