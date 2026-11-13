# VP9 Jetson yardstick development rerun — 2026-11-13

The requested seven-stream ARM rerun passes all seven I420 MD5 checks.
Current minimum-cycle ratios are 1.065–1.144 for unscaled streams and 1.153
for resize. This is a development measurement, not a verified whole-commit
production binary, a chart publication, or a causal loop-filter comparison.

## Provenance and limits

- Frozen CLI: `~/nanocodec-data/work/av1-enc-speed/bin/h3`.
- Version: `nanocodec 0.1.0 f15d9cd5`; full commit `f15d9cd5225a5c75c047a2842d6a7126131e1454`.
- Profile: profiling, per the retained build.sh; no full source manifest.
- CLI SHA256: `120dcc327dba8d284ad199e1486962ff4bbcd4284ea25e27feb25ee5266d1adf`.
- Anchor: `~/nanocodec-data/anchors/aarch64/bin/vpxdec`, WebM VP9 Decoder v1.16.0.
- Anchor SHA256: `5e70855e2f35ed15176a23439c6fd8de1e9c5dc5f6798401b341f3a442c2da11`.
- Both hashes were identical before and after the run. No rebuild was performed.

The stamped commit contains the loop-filter work landed through `241ec1a1`.
Its VP9 decoder, loop-filter and shared lpf_bytes sources match verified
`bd8d2b182fb47984935efc6f653fc7a9f81a5676`, but the complete binary commit is
not covered by that verified-head marker. This is a source comparison, not
verification of the binary. Additional changes were audited: dispatch differs
in encoder prediction_variance bounds checks; CLI main adds a stat-command
comparison before decode; framing/common differences ungate H264/HEVC
analysis helpers and CABAC bits_consumed. VP9 parsing and decode flags are
unchanged. Whole-binary layout and startup effects remain possible.

The seven input SHA256 hashes exactly match the original local
`work/vp9-dec-parity/streams` set. Historical tables at `270b535e` have small
inconsistencies for SVC, good1080 and resize; each document's original values
are retained rather than silently selecting one. No x86 rerun was made.
Both four-row MC trials were rejected and are absent. This is not an isolated
before/after loop-filter experiment.

## Protocol and results

The existing yardstick gained `--mode perf`, using jperf hardware counters.
All seven streaming I420 comparisons complete before any timing, without
writing YUV. Timing uses the existing discard commands, one process at a
time, five rounds alternating ours/vpx order (ours first in rounds 1/3/5),
core 3 and the exclusive jetson-timed.sh lock. The full command was bounded
by timeout 1500 seconds and exited 0; lock-held time was 87 seconds.
Ratios below divide the respective minima or medians. Spread is max/min−1,
so it describes these five runs rather than a confidence interval.

| Stream | Ours min M cycles | vpx min M cycles | Min ratio | Median ratio | Ours/vpx spread % |
|---|---:|---:|---:|---:|---:|
| crowd1080.3000k.ours.vp9.ivf | 2942.229 | 2725.138 | 1.0797 | 1.0787 | 0.67 / 0.54 |
| crowd1080.3000k.vpxgood.vp9.ivf | 3230.698 | 3000.023 | 1.0769 | 1.0764 | 0.63 / 0.63 |
| crowd720.1000k.svc-l2t1.vp9.ivf | 1105.443 | 1029.915 | 1.0733 | 1.0746 | 0.37 / 0.20 |
| crowd720.1000k.svc-l2t3.vp9.ivf | 1109.634 | 1041.735 | 1.0652 | 1.0662 | 0.35 / 0.35 |
| crowd720.1000k.vpxrt.vp9.ivf | 1104.517 | 965.072 | 1.1445 | 1.1445 | 0.47 / 0.59 |
| crowd720.600k.ours.vp9.ivf | 761.889 | 697.090 | 1.0930 | 1.0907 | 0.30 / 0.53 |
| resize1080.vector.vp9.ivf | 243.966 | 211.618 | 1.1529 | 1.1497 | 0.49 / 0.51 |

Invocation (uploaded yardstick and matching jperf.py in the artifact directory):

```sh
timeout -k 10 1500 ~/nanocodec-data/jetson-timed.sh python3 vp9_dec_yardstick.py \
  --mode perf --jobs 1 --core 3 \
  --bin ~/nanocodec-data/work/av1-enc-speed/bin/h3 \
  --vpxdec ~/nanocodec-data/anchors/aarch64/bin/vpxdec \
  --streams ~/nanocodec-tools/vp9par-streams --json rows.json
```

Artifacts on host and Jetson:
`~/nanocodec-data/work/astra-vp9-yardstick-20261113/` contains `rows.json`
(raw ordered rounds, commands, MD5s, stream/binary hashes), `run.log`,
`binary-before.sha256`, `binary-after.sha256`, `version.txt`, and `vpx-help.txt`.
The host additionally retains `provenance.json`. Tool validation covered
syntax/help, mocked round ordering, min/median aggregation and identity
mismatch rejection; the actual complete seven-stream run passed.
