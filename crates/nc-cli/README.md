# Native encoder and decoder

Build with `cargo build --release -p nc-cli`. The executable is `target/release/nanocodec`.

Encode raw 8-bit I420 and optionally save the encoder reconstruction:

```sh
nanocodec encode --codec av1 --input input.yuv --width 640 --height 480 \
  --fps 30000/1001 --qp 190 --frames 90 --intra-period 30 \
  --output video.ivf --recon encoder.yuv
```

Decode with nanocodec's independent Rust subset decoders:

```sh
nanocodec decode --codec av1 --input video.ivf --output decoded.yuv
nanocodec decode --codec h264 --input video.264 --output decoded.yuv
nanocodec decode --codec hevc --input video.hevc --output decoded.yuv
```

AV1 input uses IVF; H.264 and HEVC use Annex-B elementary streams. These commands accept the subset produced by our encoder and browser demo, including key/P pictures and repeated parameter headers. They do not substitute external decoder libraries. Unsupported tools or malformed/truncated data return an error and a failing exit status.

Output is tightly packed 8-bit I420 (Y, U, V), with dimensions from the stream and no file header. IVF timestamps and any nonzero time base are accepted; decoding preserves packet order and does not resample frames. Input is streamed with a 64 MiB limit per compressed frame/NAL and at most 16 parameter NALs before a picture, so movie length does not determine memory use.

For streams encoded with `--recon`, verify exact reconstruction:

```sh
cmp encoder.yuv decoded.yuv
```

`nanocodec params` lists encoder controls. Decoder controls are limited to codec, input and output; no encoder settings are needed to reconstruct a saved stream.
