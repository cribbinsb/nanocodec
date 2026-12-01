/*
 * Length arguments no allocation can hold come back as
 * NC_ERROR_INVALID_ARGUMENT instead of building an out-of-range Rust slice
 * (std::slice::from_raw_parts needs at most PTRDIFF_MAX bytes), and an empty
 * buffer may be NULL. Built and run by tools/ci/capi_check.sh.
 */
#include <stdint.h>
#include <stdio.h>

#include "nanocodec.h"

static int expect(const char *what, nc_status got, nc_status want) {
    if (got == want) {
        return 0;
    }
    printf("%s returned %d, not %d\n", what, (int)got, (int)want);
    return 1;
}

int main(void) {
    int failures = 0;
    static const uint8_t byte = 0;
    static const uint64_t reference = 0;

    nc_decoder *decoder = NULL;
    if (nc_decoder_create(NC_CODEC_H264, &decoder) != NC_OK) {
        printf("nc_decoder_create failed\n");
        return 1;
    }
    nc_decode_result result;
    failures += expect("nc_decoder_decode(size = SIZE_MAX)",
                       nc_decoder_decode(decoder, &byte, SIZE_MAX, 0, NULL, 0, &result),
                       NC_ERROR_INVALID_ARGUMENT);
    failures += expect("nc_decoder_decode(reference_count = SIZE_MAX)",
                       nc_decoder_decode(decoder, &byte, 1, 0, &reference, SIZE_MAX, &result),
                       NC_ERROR_INVALID_ARGUMENT);
    nc_decoder_destroy(decoder);

    nc_encoder_config config;
    if (nc_encoder_config_default(&config, NC_CODEC_H264, 64, 64) != NC_OK) {
        printf("nc_encoder_config_default failed\n");
        return 1;
    }
    nc_param param = {0};
    nc_encoder *encoder = NULL;
    failures += expect("nc_encoder_create(param_count = SIZE_MAX)",
                       nc_encoder_create(&config, &param, SIZE_MAX, &encoder),
                       NC_ERROR_INVALID_ARGUMENT);

    nc_rtp_receiver *receiver = NULL;
    if (nc_rtp_receiver_create(NC_CODEC_H264, 0, 0, &receiver) != NC_OK) {
        printf("nc_rtp_receiver_create failed\n");
        return 1;
    }
    failures += expect("nc_rtp_receiver_push(size = SIZE_MAX)",
                       nc_rtp_receiver_push(receiver, &byte, SIZE_MAX),
                       NC_ERROR_INVALID_ARGUMENT);
    /* An empty datagram is malformed RTP, not a bad pointer. */
    failures += expect("nc_rtp_receiver_push(NULL, 0)", nc_rtp_receiver_push(receiver, NULL, 0),
                       NC_ERROR_RTP);
    nc_rtp_receiver_destroy(receiver);

    if (failures) {
        return 1;
    }
    printf("oversized lengths are rejected; empty buffers may be NULL\n");
    return 0;
}
