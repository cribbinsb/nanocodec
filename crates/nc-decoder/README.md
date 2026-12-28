# nanocodec-decoder

One decoder interface over the H.264, HEVC, VVC, AV1, VP9 and AV2 decoders of nanocodec: made from a codec and, for streams stored in MP4 or Matroska, their configuration record; packets with their times in, pictures in display order with theirs out, and a reset for a jump to another key frame.

This is one of the crates of [nanocodec](https://github.com/cribbinsb/nanocodec).
Most users want the [`nanocodec`](https://crates.io/crates/nanocodec) crate,
which re-exports this one as `nanocodec::decoder`. In Rust code this crate's
library is `nc_decoder`.

- Repository: <https://github.com/cribbinsb/nanocodec>
- Documentation and results: <https://cribbinsb.github.io/nanocodec/>

## Licence and patents

BSD-3-Clause (`LICENSE`). Code reimplemented from other permissively
licensed projects is credited in `THIRD_PARTY.md`. The licence grants no
patent rights: H.264, HEVC and VVC are covered by patents, and using these
codecs may need licences from their holders.
