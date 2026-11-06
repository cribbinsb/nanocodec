# clipset — building raw YUV clip sets

`extract.py` turns a selection file into raw 8-bit I420 clips plus the clip
set JSON that `nceval` reads.

```
python3 clipset/extract.py clipset/smoke.json
# -> ~/nanocodec-data/clips/smoke/<clip>.yuv and ~/nanocodec-data/clips/smoke.json
```

Selection entries: `name`, `source` (must be in the inventory), `start`
(seconds), `frames`, `width`, `height`, optional `fps` (frame-rate
conversion; avoid upsampling — it duplicates frames and makes clips easy),
`content_class` (one of `nceval/clips.py: CONTENT_CLASSES`) and `split`
(`train` / `val` / `test`).

- Scaling uses lanczos.
- The source bitrate is read from the inventory and scaled down linearly by
  pixel rate when downscaling. That makes the 50% rule stricter, never looser.
- Each output's SHA-256 is recorded. Clips whose file still matches are not
  rebuilt.

`smoke.json` is a 3-clip, 60-frame set for checking the harness end to end.
It is not a benchmark.
