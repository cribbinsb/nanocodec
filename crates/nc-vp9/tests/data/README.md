# VP9 reference vectors

`libvpx-bool.bin` (3559 bytes) is produced by
`python3 tools/codegen/gen_vp9_bool_vector.py` using libvpx v1.16.0 commit
`1024874c5919305883187e2953de8fcb4c3d7fa6`'s original C writer. It contains
20,000 symbols, cycling every eight-bit probability and taking bits from the
specified xorshift32 sequence. The Rust test compares bytes and decodes every
symbol. SHA-256:
`04d8b7bc8ef43db168a861ff6657cc761dc7da591f0ab7119721d250ffae4ee5`.

`keyframe-64x48.vp9` (292 bytes) is a raw first-frame packet from libvpx
v1.14.1, produced with `LibvpxRealtime(8)`, public quantizer 40, GOP 3, 30 fps,
one frame. Input Y is `(5*x + 3*y) % 256`, U=100, V=155, planar 8-bit 4:2:0.
Its native qindex is 160; the compressed header is 18 bytes and tile 256 bytes.
SHA-256:
`d39d240a1de5364a474d399490f66ad581355edec03f5000bccbe98e686a2a4e`.
The installed producer binary's SHA-256 is
`43186fb41ad28ae0873d125f0d8250fc49c3d5104374a56a98eb03c8653fd1d9`.
This fixture is explicitly not claimed to have come from the newly pinned 1.16
anchor build. The header smoke tool regenerates equivalent synthetic coverage
with whichever fingerprinted reference executables are installed.

Both are synthetic test data, not performance measurements. Reference software
notices are retained in `docs/licenses/libvpx/` and `THIRD_PARTY.md`.
