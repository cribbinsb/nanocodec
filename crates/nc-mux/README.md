# nanocodec-mux

Container files around coded video packets: MP4 (whole files, or a start segment and one fragment for each group of pictures), Matroska and WebM. It takes packets in decoding order with their times (H.264, HEVC, VVC, AV1, VP9), copies an AAC or Opus track as it is, and writes rotation, edit lists and droppable-frame marks. It also gives a stream's configuration record (`avcC`, `hvcC`, `vvcC`, `av1C`, `vpcC`) and its packets in container form.

This is one of the crates of [nanocodec](https://github.com/cribbinsb/nanocodec).
Most users want the [`nanocodec`](https://crates.io/crates/nanocodec) crate,
which re-exports this one as `nanocodec::mux`. In Rust code this crate's
library is `nc_mux`.

- Repository: <https://github.com/cribbinsb/nanocodec>
- Documentation and results: <https://cribbinsb.github.io/nanocodec/>

## Licence and patents

BSD-3-Clause (`LICENSE`). Code reimplemented from other permissively
licensed projects is credited in `THIRD_PARTY.md`. The licence grants no
patent rights: H.264, HEVC and VVC are covered by patents, and using these
codecs may need licences from their holders.
