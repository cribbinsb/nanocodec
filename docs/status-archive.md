# Status archive (November to 2026-12-10)

History only: dated notes that `STATUS.md` carried until 2026-12-22, newest work not always first.
For where things stand now read [STATUS.md](STATUS.md).

**Dev clips are the representative dev sets (2026-12-10, owner: "switch the dev clips to the
right ones"):** every dev tool (fast loop, adoption screen, pool_ab, chunk_eval, refit, fit_gate,
structure labels and trainer) draws dev-A (`nceval.devsets`: twins of the benchmark's own
sources, unused VC-1K and AOM-CTC), with dev-B as the fresh confirmation draw; quotas follow the
benchmark's clip mix. The graded pool (no source collection shared with 96 of the benchmark's 97
clips; its fast loop read ~2 points optimistic in 10 of 10 cells) is no dev source any more.
Labels, fits and offline captures made on the old pool must be redone on dev-A before reuse.
See docs/PROCEDURES.md "Representative dev sets".

**Rate control is one interface (2026-12-07, owner):** every rate-controlled stream runs a
`RateControl` implementation; the default (`rate.controller` 0, 4 an alias) is
`DefaultController` driving the level engine `LevelEngine`, the port of the former built-in
controller, which was deleted after the port coded all 387 preset streams identically. Rate
control reads no start-up look-ahead (dropped by owner ruling; the benchmark already ran
without it). See [handoff/rate-control-interface.md](handoff/rate-control-interface.md).

**Key-frame (I-frame) size (2026-11-30):** the persistent record of everything found, tried and
decided is [handoff/key-frame-size.md](handoff/key-frame-size.md). Read it before any key-frame
work and update it after every finding.

**RTP transport (2026-11-27, owner-approved):** new crate `nanocodec-rtp` packetizes and
depacketizes our streams for RTP/WebRTC: H.264 (RFC 6184), HEVC (RFC 7798), VVC (RFC 9328),
AV1 with the Dependency Descriptor built from the encoder's layer structure (L1Tn, L2/L3, K-SVC),
VP9 (RFC 9628, temporal and spatial layers, Full and K-SVC: since 2026-11-27 our VP9 SVC codes
every layer frame shown and error resilient, as libvpx does, handoff/spatial-svc.md §17). In the CLI (`encode --rtp`,
`packetize`, `depacketize --layers`), the C API and the browser module. Interop both ways with
GStreamer and Pion, loss/reorder checks, SVC forwarding by the descriptor, and Chrome decoding
our packets over WebRTC bit-exact (H.264, AV1 L1T1/L1T3/L2T2, VP9 L1T1/L1T2 and L2/L3 SVC
and K-SVC, whole and forwarded to each lower layer). See
[handoff/rtp.md](handoff/rtp.md).

**Jetson cache locality (2026-11-18):** CDEF now reuses bounded source bands
across AV1/AV2 encode/decode, including u16, and raw I/O avoids repeated buffered
row copies across codecs. Isolated native AV1 Veryfast cycles fall 1.22–1.48%
for CDEF; I/O total CPU falls 1.30–1.63% without reconstruction, 3.08–4.69% with
it. Five public Zen 5 AV1 Faster probe sequences average 0.97% fewer cycles for
the final exact bundle over four layouts per side. All 297 preset streams
remain identical; all 539 landing streams conform. The instruction-cache
pressure is not claimed fixed. See
[the evidence and cache-fix handoff](handoff/astra-kernels-20261118.md).

**Browser 10-bit decode (review branch, 2026-11-16):**
`feature/ext-wasm10` adds native-depth nc-web output and a reused eight-bit
display conversion, plus profile-led SIMD128 u16 extensions in the existing
AV1, HEVC/VVC and VP9 families. See [the review handoff](handoff/ext-wasm10.md)
for verification and timings. Reserved for coordinator merge; not landed
or published.

**Spatial SVC is its own optimisation target (2026-11-12, Mark; VP9 added
2026-11-13):** one AV1 or VP9 stream with a 360p30 base and the 720p30
picture, `--scalability L2T1 --preset medium` (the codec's Default +
`spatial.layers = 2`; `--scalability L2T3` for three temporal layers) and
`--scalability L2T1 --preset fast` (the codec's Fast levers + two SVC speed
levers), for `--codec av1` and `--codec vp9`, tracked on
their own chart, [svc-chart.md](results/svc-chart.md) (`nceval.svc_chart`):
rate = total stream, BD-J of the 720p output vs single-layer x264 medium,
base layer vs the codec's Default at 360p alone, speed timed in pairs with
x264 medium (x86 reserved core, Jetson core 3). On the chart's 8 shared clips
(libvpx's rate floor drops two): AV1 medium L2T1 -44.9% / L2T3 -46.6% at 0.81x /
0.86x x264's x86 speed; AV1 L2 Fast -40.1% at 1.16x; VP9 medium L2T1 -40.7%
(base -0.7%) / L2T3 -42.4% (base -3.1%) at 0.83x / 0.87x (22.3 / 23.4 fps
Jetson); VP9 L2 Fast -35.2% (base +16.4%) at 1.10x (33.7 fps Jetson). References:
libaom `svc_encoder_rtc` rt 10 L2T1 -8.7%; libvpx `vp9_spatial_svc_encoder`
L2T1 rt 9 +27.4% (1.07x), rt 7 +30.3%; simulcast of our AV1 / VP9 Default
-33.3% / -29.6%; single-layer AV1 / VP9 Default -53.0% / -50.1%. The tuner
optimises them as presets of their own (`nceval.tune_pool`: J of operating
point 0 at the total rate, the base layer a constraint; handoff/tuning.md
"Spatial SVC presets"); VP9's base layer is the weak spot. The enhancement
layer recovers from a starved key (`static_recovery.rs`
`av1_svc_presets_recover`, `vp9_svc_presets_recover`), and the Fast presets'
enhancement pictures coded from the base only use the exact transform. The
browser demo encodes all four presets and switches operating point on the
fly (`web/tests/svc-operating-points.py`, AV1 and VP9). See
[spatial-svc handoff](handoff/spatial-svc.md) §7-10.
**Three-layer AV1 SVC (2026-11-13):** 180p + 360p + 720p (L3T1 / L3T2 /
L3T3, every operating point bit-exact in dav1d, aomdec and ours),
`--scalability L3T1 --preset medium` / `--preset fast`, on the SVC chart: L3T1 -39.6% / L3T3 -41.7%
op 0 (22.3 / 23.3 fps Jetson, 51.9 / 54.3 x86), AV1 L3 Fast -33.7% at
39.9 / 75.4 fps; three-way simulcast -33.7%, libaom `svc_encoder_rtc` L3T1
rt 10 -6.7%. Lower operating points vs AV1 Default alone: 360p +20.5%
(L2T1's base: -6.5%; the 180p layer it carries buys it little), 180p +4.9%.
Open: op 0 is ~+28% vs single-layer AV1 (target +25%); the tuner's shares
study needs three-layer guards first (handoff/tuning.md). See
[spatial-svc handoff](handoff/spatial-svc.md) §12.

**Experimental AVX-512 DSP tier (2026-11-12):** runtime Ice Lake feature-set detection (GFNI included; owner decision 2026-11-16),
per-instance AVX2 fallbacks and `NC_DSP_ISA` forcing. Motion SAD, larger
SATD/variance blocks, shared transforms and AV1 quantisation have wide
kernels; codec pipelines and presets are unchanged. Sapphire Rapids / Ice
Lake SDE checkasm pass over 1.29 million cases each; all 36 six-codec Default/Fast identity
cases match native AVX2. Round-two hardware results show AV1 Faster gains
of 8.0% on Zen 5 and 4.5% on Sapphire Rapids; H.264 Faster is neutral on
Zen 5 and loses 0.9% on SPR. Small-block fallbacks benchmark near parity.
The measured losing row kernels now separate full chunks from tails and
reduce moments in registers; this repair awaits coordinator hardware timing.
Unproven AVX-512 border/general-copy overrides are removed. Plane SSE,
64-wide full-pel puts, compound averaging and downscaling remain.
Narrow copies, fractional MC and loop filters retain their existing paths. See the
[coverage and timing handoff](handoff/avx512.md).

**ICL encoder kernels (2026-11-16):** shared packed-word full/pruned32
forward transforms improve Zen 5 AV1 Default/Fast throughput by 1.41/1.49%
on three public CTC clips (Faster/Veryfast unresolved), with VP9/HEVC/VVC
also gaining. The linear VVC ALF row is separately 45.6% faster in isolation,
+0.62% VVC throughput. Streams remain identical; negative controls and trial
history are recorded. See [forward handoff](handoff/astra-avx512-encode.md)
and [ALF handoff](handoff/astra-icl-alf.md). Deblock batching remains open.

**Shared prediction/reconstruction copies (2026-11-17):** plain, rounded-average
and byte-to-i16 prep copies share one family across encoder and decoder callers,
with scalar/AVX2/ICL/NEON/SIMD128 tiers. Quiet paired Jetson release AV1 cycles
fall 0.64% Veryfast / 0.66% Faster; whole decode falls 2.52%. All 297 preset
streams are identical, all tiers exact and all 539 landing streams conform.
See [the copy handoff](handoff/astra-shared-copies.md).

**Shared AV1/AV2 byte CDEF (2026-11-16):** AVX512ICL interior filtering
uses dav1d-style byte register tables, GFNI constraint shifts and VNNI dot
products for luma and chroma; AVX2 imports its rounded-high pixel adjustment.
The scalar and padded/high-depth references remain. Native AWS x86, SDE,
Jetson NEON and SIMD128 checkasm pass; adoption uses exact identity rather
than a speed-proof gate. See [CDEF handoff](handoff/astra-cdef-byte.md).

**Shared preanalysis block statistics (2026-11-16):** the remaining
mean/variance/SAD/static finishing loop uses one DSP graph across 8 AVX2 /
16 ICL / 4 NEON or SIMD128 blocks. Release AVX2 lowlight caller + kernel
1,049,121 ->333,694 instructions/P (-68.2%); whole crowd AV1/HEVC/VVC
-0.534/-0.668/-0.359%, identical profiled streams. See
[statistics handoff](handoff/astra-preanalysis-stats.md).

**Shared 4/8-wide variance (2026-11-16):** AVX2/AVX512ICL use one SVT-style
packed-byte row graph for variance, prediction energy and block sums across
all six codecs; ICL uses VNNI square accumulation. Scalar and other ISA
references remain. See [narrow-statistics handoff](handoff/astra-variance-byte.md).

**AV1 adaptive coded resolution, default on (2026-11-11):** while rate
control plans past qindex 255, AV1 codes inter frames at half size per
dimension without a key frame (frame_size_override, scaled references,
render_size = stream size) and switches back when the rate allows (every
AV1 preset, Faster included; `resolution.adaptive`). Eval scores what a
player shows: frames scaled back to the stream size (`nceval.display`).
720p CBR 100 kbps, PSNR-Y / MS-SSIM: Crowd Run 20.40/0.622 -> 20.50/0.636,
Park Joy 19.86/0.612 -> 20.02/0.625; VMAF v1 (near zero there) is lower
on Park Joy (5.4 -> 2.3).
Food Market and every 300 kbps point never switch (identical streams).
Owner's verdict on the crop sheets: visually about equal to coding 360p and
upscaling, perhaps a slight improvement. Screen: proxy-6 J_real +0.0%
(nothing switches), VAL-proxy-5 -0.1% (one clip switches). Off-path
streams identical, instructions within noise; WASM switch frames 7 / 22 ms.
See [handoff](handoff/adaptive-resolution.md).

**Conformance at landing, not in evaluation (2026-11-11, Mark):**
evaluation (screens, boards, sweeps, charts, tune) scores our encoder's
reconstruction and decodes nothing (`--gate off`, the default; `sample` /
`full` stay for explicit use; screens no longer re-encode passing
candidates). Conformance is `tools/ci/landing_conformance.py`, run by
`land.sh` for every change that can alter a stream: 76 short streams over
every shipped preset of all six codecs (layers, frame holds, intra refresh,
starved keys, 720-line frames) bit-exact in both standard decoders and ours,
~10 s. Published numbers come from landed builds. See
[PROCEDURES](PROCEDURES.md) section 2.

**Frame hold, default on (2026-11-11):** an input frame that would not
change the picture (exact or near-exact repeat of the last *coded* frame)
is not coded and takes no place: no index, no layer, key, LTR or analysis
step; rate control drains the buffers for its time and spreads the budget
it saved over the next 8 coded frames. At fixed QP a repeated input codes
byte for byte as the input without the repeats (all six codecs,
`crates/nc-cli/tests/frame_hold.rs`). Sources repeating every other frame
(`fit_lowlight_bdd_still2` / `fit_pan_bdd_ce82`, real-use ladder, A/B vs
`hold.enable=0`, mean BD of PSNR-YUV/VMAF v1/MS-SSIM): H.264 -11.7% /
-20.2%, AV1 -4.8% / -12.3%, HEVC -19.1% / -20.3%. Normal clips: VAL holds
nothing; on TRAIN only `bodycam_antare_0815` and `bodycam_bc1` hold one
exact repeat each. Their PSNR-YUV and VMAF v1 BD stay within ±1.5%; the
screen's J_real there (+0.4..+3.3%) is the MS-SSIM subsampling trap in the
handoff (every 4th frame, shifted against the cadence by the hold). Detector
cost: none (it reads the frame's pre-analysis, which analysis reuses). Only
a *recurring* repeat is held (another within `hold.recur_frames` = 8 inputs):
an isolated one, typically a clip's duplicated first frame, is coded, since
holding it after the first key cost held-out AV1 up to 6% J_real
(`cevo_indoor_night`). The browser demo shows a held frame as a repeat. See
[realuse handoff](handoff/realuse.md#frame-hold-landed-2026-11-11-default-on).

**Periodic-key collapse fixed (2026-11-10):** static regions no longer drop
for good after a periodic key (browser demo, waterfall 360p15 300 kbps: left
strip AV1 26.0 -> 29.6 dB, H.264 26.5 -> 32.6, VP9 26.5 -> 31.9 after an
off-seam key). One key path for every key plus a reuse term that refines
still blocks a coding degraded; costs J_real +0.2..+0.4% on single-key TRAIN
(VP9 +0.9%); see [rate-control handoff](handoff/rate-control.md).

**VVC temporal layers (2026-11-10):** two- and three-layer hierarchical P
use the shared engine, including adaptive structures and per-slot TMVP. CLI
extraction and the temporal-layer conformance runner support VVC. All 30
operating points across 12 cases match reconstruction in our decoder, VVdeC
and FFmpeg 8.0.1; see [handoff](handoff/vvc-temporal-layers.md).

**AV1 decoder conformance (2026-11-16):** libaom's Main-profile vectors
through the generic runner (`tools/ci/av1_conformance.sh`, suite
`av1-libaom`, MD5-exact against aomdec): **242/242** (8-bit 176/176,
10-bit 66/66: quantizers, film grain, monochrome). 10-bit decode is still
scalar (about 9x dav1d's time on 1080p); `docs/handoff/high-bit-depth.md`.

**VVC decoder Main 10 (2026-11-16; 226/226 since 2026-11-18, re-run 2026-11-21 at
2a5aa4a86):** all 226 official vvc-v1 streams (9/9 8-bit, 217/217 10-bit),
MD5-exact against VTM, with reference picture resampling (`feature/vvc-rpr`)
and long-term references; the general decoding path runs at the sequence's
sample type (8-bit `u8`, deeper `u16`). The field-pair streams (`FIELD_A_4`,
`FIELD_B_2`) pass with interleaved field output (38d6e6c6d); see
[corpus handoff](handoff/vvc-foreign-corpus.md) and
[high-bit-depth handoff](handoff/high-bit-depth.md). 8-bit decode within
+0.5 % instructions.

**VVC decoder conformance (2026-11-10; since 2026-11-23: 226/283 official
H.266.1 streams, all Main 10 but two, see docs/FAQ.md#conformance):** then 9/9 official 8-bit streams,
all 313 pictures MD5-exact. General I/B pictures and monochrome output use the
existing decoder and shared DSP, including rectangular prediction, CCLM, joint
chroma, ISP/MTS/LFNST, 64×64 transforms, LMCS/ALF, SBT, affine PROF, BDOF and
DMVR. The last mismatch was boundary strength at a transform-only edge inside a
geometric CU. No 10-bit decoding was added. Scope is the pinned first-edition
8-bit selection; see [decoder handoff](handoff/vvc-decoder-conformance.md).

**VVC decoder performance (2026-11-10):** shared refinement SIMD
(AVX2/NEON/SIMD128), in-place chroma deblocking, bounded scratch reuse and cached
primary-transform basis weights preserve 9/9 conformance. Each ISA passes
1,159,912 checkasm comparisons. Jetson instruction counts decrease 1.60–4.55%
on six tested own streams and 33.75–41.94% on two official three-picture
prefixes; corresponding combined host prefix reductions are 29.75–36.32%.
These are instruction counts, not timing claims; see the
[combined decoder evidence](handoff/vvc-decoder-conformance.md#combined-decoder-performance-validation-2026-11-10).

**H.266/VVC (2026-11-09):**
`feature/h266-experimental` adds `nc-vvc` through the ordinary shared-engine
block path, native CLI encode/decode, and a bounded subset decoder. Initial
scope is 8-bit 4:2:0, 8–32 quadtree blocks, all 67 square intra modes, forward inter,
skip/merge/AMVP, full DCT-II residuals, deblocking and edge-offset SAO. Shared
engine motion/mode/partition planning and CBR remain in use; transforms,
interpolation and SAO reuse shared DSP. VVC prediction/PDPC and deblocking now
have AVX2/NEON/SIMD128 dispatch; quantization, reconstruction and planner SSE
reuse shared SIMD kernels (see [SIMD handoff](handoff/vvc-simd.md)). Colour VUI
and key QP offsets work. Angular prediction uses shared AVX2/NEON/SIMD128
kernels; all directions enter shared-engine SATD shortlisting before backend
transform RD ([angular details](handoff/vvc-angular.md)). Independent chroma
selection compares derived and all four explicit directions through shared DSP
([chroma details](handoff/vvc-chroma.md)).
The streamed eval harness has VVC adapters and FFmpeg/VVdeC gates. Native NEON
correctness checks now pass. Instruction profiling found repeated scan-table
construction; precomputing scans cuts the measured static key cost by 23.24%
and estimated P cost by 10.06%, with identical stream/reconstruction hashes
([profile details](handoff/vvc-instructions.md)). No wall-clock speed, quality
parity or tuned preset is claimed. It is not landed.
See [VVC handoff](handoff/vvc.md) for limitations, decoder gates and next steps.

**Preset separation (2026-11-08, presets2 agent):** Default and Fast are now
two Pareto points (PROCEDURES "Preset roles"): Default is the quality point
(k ≈ 0.2, no CPU cap), Fast the speed point that carries the SVT M12 rtc CPU
bar; Default must cost ≥ 1.5× Fast. Before this, Default/Fast differed by
only 2.6–2.7% host P instructions (q180 / HEVC 36; 8% / 5% at q220 / 42).
AV1 Default (ad3a648) adds sub-pel margins 1, the ungated integer probe, the
cheap-vector refinement and (until the fix below) inter transform splits (energy 0.25): cqp
proxy-6 PSNR-YUV / VMAF v1 −6.53% / −6.22% (every class better), J_real
proxy-4 −4.0% full / −2.9% low, worst-1% better, no guard; +29.7% P
instructions (q180), +20% (q220). AV1 Fast is unchanged (pinned), so the
ratio is 1.33 / 1.30 until the Fast point from the running Pareto study
(`nceval.tune`, studies `presets2-av1-c`, `presets2-hevc-c`) lands. HEVC's
quality arms are nearly exhausted (seed 0 −0.93% at +4.8%, SAO row 1 −0.72%
at +8%, a 7-arm bundle only −1.1% at +36%), so its ratio must come mostly
from a faster Fast. Evidence: `~/nanocodec-data/work/presets2/`.
**Inter transform split back off in AV1 Default:** it grew
static_otw_homes390 P frames 4.45x for +0.6 dB at q146 (+155% PSNR BD vs
SVT on that clip; static class -14% -> +38%); the split's RD costing is
being fixed before it returns.

**H.264 presets (2026-11-10):** two, like every codec: Default and
H.264 `fast` = Default without trellis plus `h264.inter_zero_luma_scale` 1.25
and `decision.subpel_quarter_needs_half_move` 1 (the set first named
H.264 `faster`; the trellis-only Fast was dropped: same BD within 0.3%,
slower). Fast is 1.12x / 1.17x openh264's Jetson time at matched rate,
J_real -21.6% vs openh264. CAVLC rejected (J ~ +9). Default/Fast CPU is only
1.11x on the Jetson (1.15x x86 instructions), far below the 1.5x rule. docs/handoff/h264-fast.md.
AV1 Default adopted the key-frame intra bundle (directions, angle deltas,
filter intra; J_real TRAIN −0.3 at k 0.1). AV1 Default/Fast now 1.54x
(q180) / 1.43x (q220), Jetson:x86 2:1, on crowd09 + bodycam; 1.75x / 1.50x
with static_cam22 under the new cost-clip protocol (docs/handoff/presets.md).

**Preset ratio (2026-11-09 09:00):** Default (quality point, k 0.1) /
Fast host P instructions: AV1 1.49x (q180) / 1.35x (q220), HEVC 1.48x
(QP 36) / 1.44x (QP 42) (HEVC Fast e523a2cc: DC-only P intra, exact-rank
1.1). The parameter front is exhausted; structural Fast levers are next
(docs/handoff/presets.md).

**Open item: AV1 Fast crowd vs SVT at 150 frames (2026-11-09).** Shipped
AV1 Fast's crowd class J_real is +1.0% vs SVT M12 at 150f (it passed at
60f): it misses the Fast bar on crowd. To be bought back by the quality-side
work in flight (trellis, gated top-k RD, adaptive disposable frames).

**Engine weakness: bodycam worst frames under CBR (2026-11-09).** On
bodycam_bc1 our worst-1% P-frame PSNR-Y is +20–24% vs SVT M12 (BD on the
worst-1% curve; CBR ladder, 60f) in AV1 and HEVC, Default and Fast alike,
while bodycam J_real is −16 to −18%. 413ab20 closed only 2–4 points of it.
Tied to first-key sizing; the H.264 and rate-control agents own it. The
start-up lookahead (first key capped under camera motion, H.264/AV1 0.3,
HEVC 0.5; handoff/rate-control.md) does not fire on bodycam_bc1, whose
frame 1 repeats frame 0. Until it
is fixed, Fast's per-class worst-1% vs SVT may be at most +5 points over
today's shipped Fast's value in any class; every other Fast-bar term stays
absolute vs SVT (PROCEDURES "Preset roles").

**VP9 on the shared engine (2026-11-08):** VP9 is now an ordinary engine
backend (engine partitions, ME, mode decision, rate control; 64x64 SBs,
transforms to 32x32, find_mv_refs, libvpx-exact deblocking). Browser demo
scene at 300 kb/s: 29.0 -> 36.9 dB PSNR-Y (HEVC 39.2). Streams bit-exact in
vpxdec, FFmpeg and our decoder. See [VP9 handoff](handoff/vp9.md); the
paragraph below now applies to AV2 only.

**VP9 / AV2 (merged from `feature/vp9-av2` in c964afc; audited 2026-11-08):**
both are standalone picture encoders behind the `OWN_PICTURE_PIPELINE` hook.
They take only the frame type, quantizer and reference from the shared engine
and bypass its partition planning, motion search, mode decision, AQ and
loop-filter hooks, against the shared-engine requirement. Both are being
rewritten onto the shared engine; treat their current compression (VP9 +75% to
+230% VMAF BD-rate vs libvpx rt s8, AV2 +103% vs AVM on one clip, 16-48 frame
prefixes) and CPU numbers as placeholders. Streams decode bit-exactly with
vpxdec + FFmpeg native VP9, and avmdec + dav2d. They require dimensions
divisible by eight and one temporal layer; the any-even-size and
hierarchical-P statements below apply to H.264/HEVC/AV1. Details:
[VP9/AV2 handoff](handoff/vp9-av2.md).

**Earlier main-branch handover:** experiments were paused at the user’s request;
checkpoints were preserved. Start with [next-agent handover](handoff/next-agent.md)
for accepted state, experimental branches and exact resume instructions. Historical
“running” statements below are superseded by that handover.

**2026-11-09 (VMAF-v1 defaults rechecked under J_real):** AV1 Default now
deblocks (`av1.loop_filter = 1`): full TRAIN J_real quality −5.1%, 0/18 clips
worse, +7.5% instructions (J_real −3.6% at k 0.2). It was rejected on VMAF v1
alone; Fast keeps it off. HEVC rounding/chroma offset/SAO/shave and AV1 rounding,
chroma delta-q and CDEF secondary are all kept: see the HEVC and AV1 handoffs.

**2026-11-08 (AV1 transform trees, deblocking):** both landed default off
and registered for the joint search. Inter transform trees
(`av1.inter_tx_split`): −3% BD ungated but +15–25% CPU; the best gate
(energy 0.25) is J ≈ +0.3, the quality-first candidate. Deblocking
(`av1.loop_filter`) wins PSNR but loses VMAF on texture clips at every
strength. See the AV1 handoff.

**2026-11-08 (AV1 key frames):** key frames are now partition-planned by a
transform-based leaf cost (`planner.intra_plan=2`, AV1 only; was a fixed 16x16
DC grid) and keep the inter chroma/luma step ratio (`av1.keyframe_chroma_scaled`;
the −24 chroma offset had clamped key chroma qindex to 0 at high quality).
TRAIN6 150f PSNR-YUV/V1 BD −3.78%/−5.04%, every clip better; +110–215M
instructions per 720p key frame. VAL confirms: −6.75%/−5.82% (native V1),
11/12 clips better; long GOP neutral. Key frames also search DC/V/H/smooth/
Paeth by transform RD (`av1.keyframe_intra_modes=2`): TRAIN15 −1.28%/−2.19%,
+172M instructions per key frame. See the AV1 handoff.

**2026-11-08 (any even size):** every codec accepts any even picture size
(e.g. 1884x720, 1916x1076, 642x362). The engine pads the source to the
backend's coded size by edge replication; H.264 signals frame cropping, HEVC a
conformance window (8-aligned coding), AV1 the true frame size with 8x8-aligned
block coding and references clamped to the frame size, AV2 a sequence-header
conformance window over 8-aligned coding (avmdec crops; dav2d 237229e outputs
the coded frame, so `nceval.dav2d_crop` crops it). Our decoders output the
visible size; aligned sizes stay byte-identical. The conformance matrix
covers the odd sizes in all three codecs, now including our own decoder.

**2026-11-08 (hierarchical P):** `--temporal-layers 2|3` codes dyadic
L1T2/L1T3 hierarchical-P in all three codecs and decoders (native + WASM):
H.264 nal_ref_idc/sliding window, HEVC TemporalId sub-layers + RPS, AV1
temporal-layer OBUs + operating points. `nanocodec extract --max-layer M`
gives trick-play sub-streams; every operating point is bit-exact in our
decoder and JM/HM/ffmpeg/aomdec/dav1d (`tools/ci/temporal_layers_conformance.sh`).
Since 2026-11-09 a flat mini-GOP of an adaptive layered stream codes exactly
as a flat stream (HEVC Default TL2 TRAIN J_real -0.7; static-detect.md), and
`layers.adaptive_min_still` (off) can restrict layering to scenes the
stillness detector (`still.*`) finds static; neither L1T2 nor the gated
zero-vector shortcut passed J_real as a Fast lever.
Rate control is layer-aware. Content-dependent: on 4 static TRAIN clips
(nceval.screen, native VMAF) L1T3 saves 10.5–11.0% PSNR / 7.2–9.7% VMAF in
all three codecs (L1T2 7–8% / 5–7%); on moving H.264 clips layered costs
+2–10% PSNR / +6–12% VMAF. With `--temporal-layers 2|3` the structure is now
adaptive per mini-GOP (layered on still/low-motion scenes, flat on camera or
heavy motion); VAL-150 vs flat: H.264 −11.5%/−9.0%, HEVC −6.9%/−10.9%, AV1
−5.3%/−2.2% PSNR/VMAF. Flat (one layer) stays the overall default pending
layered CBR. See the hierarchical-P handoff.

**2026-11-08 (HEVC Default CPU, chroma):** HEVC Default adopts Fast's subpel
seed gate, SAO row step 4 and packed forward transforms, plus coarse P-frame
intra search: ≈−14% host instructions (native timing pending). Chroma offsets
now HEVC −6 (Default and Fast), H.264 −3, AV1 −32, all VAL-confirmed. homes390
vs VP9 diagnosed (residual-coding texture trade; no safe fix). See the HEVC handoff.

**2026-11-08 (engine):** DC-aware intra test on by default for H.264 and HEVC
(HEVC also tries intra on every inter block); fixes the antare outlier. VAL-150
PSNR/V1 BD: H.264 −6.07/−3.69%, HEVC Fast −3.76/−0.84%. AV1 lost V1 on VAL and
keeps it off. See the HEVC handoff.

**2026-11-08 (HEVC speed):** exact HEVC savings (deblocking strengths,
residual bookkeeping) cut host instructions 5.9% on low-light city / 4.7% on
crowd with identical streams (now −7.4%/−6.6% with a second exact batch,
including a CLI zero-copy ingest); profile vs SVT, a Jetson stack profile and
rejected heuristic screens are in the HEVC handoff.

**2026-11-08:** AV1 Fast adds the modeled strong-luma CDEF cap (scale 3): TRAIN
−0.71%/−0.45% PSNR/V1 vs previous Fast; follow-up VAL +0.17%/−1.00%; vs SVT
VAL +12.85%/−1.68% (was +12.60%/−0.69%). OTW390 PSNR +7.5% disclosed. See the
AV1 Fast handoff.

AV1 Fast now uses the .1 subpel seed gate alongside .0094 gated integer probes.
The seed update saves2.69%body/3.91%crowd CPU in four native rounds; incremental
held-out PSNR/V1 BD+1.018%/+1.109%, worst crowd V1+4.035%. All68 fresh VAL
points pass own/two-standard reconstruction checks. Direct current Fast VAL
versus SVT: PSNR+12.600%/V1−.690%; uniform parity remains unfinished.
See [AV1 Fast handoff](handoff/av1-fast.md). Browser20cdd65 includes the accepted HEVC early merge plus AV1 seed.1;
eight WASM/native/standard CQP+CBR checks and served-byte verification pass.

Read with `docs/PROCEDURES.md` (how), `docs/ARCHITECTURE.md` (why), `CLAUDE.md`
(rules). Per-area detail and next steps are in `docs/handoff/<area>.md`; the
AV1 gap diagnosis is in `docs/analysis/av1-vs-svt.md`; the full list of
next ideas is `docs/IDEAS.md`. Branch:
`phase0-harness`.

## Current Fast performance checkpoint

The pinned full-frame V1 TRAIN reference set is now complete:15 natural sources,
60legal SVT points (58fresh/2reuse),150frames each. Mean BD-rate versus SVT:

| Preset | TRAIN PSNR | TRAIN V1 | held-out PSNR | held-out V1 |
| --- | ---: | ---: | ---: | ---: |
| AV1 Default | −2.60% | −0.15% | +10.58% | −4.03% |
| AV1 Fast (seed .1) | +0.66% | −1.71% | +12.60% | −0.69% |
| HEVC Fast (early merge .03) | −0.50% | −9.97% | −3.36% | −10.60% |

Negative means less bitrate at equal metric. Held-out covers10 natural sources;
noise families are reported separately. Mean values conceal large individual
outliers. Current AV1 TRAIN V1 deficits are concentrated in lowlightPP22_004
and MEVA hospital, now under targeted CDEF investigation. Evidence:
`work/overnight/current-cross-codec/report.json`,
`work/overnight/cdef-agent/svt-train15-v1/summary.json`, and seed VAL audit.

HEVC Fast now includes the .05 subpel seed gate: native CPU−6.94% bodycam/
−8.73% crowd versus previous Fast, for held-out PSNR/V1 BD+0.877%/+0.723%.
All70 fresh VAL points conform; TRAIN pan-low noise loses1.181V1 points at
200kbps, while worst VAL noise loss is.00856points. Direct HEVCFast VAL
versus SVT M12 RTC: PSNR−4.252%/V1−10.694%; see the HEVC handoff.

The last combined reference checkpoint (d912cfc, before HEVC early merge),
five original TRAIN content classes,150 frames,
three balanced Orin core3 rounds: Fast AV1 CPU/SVT geometric mean **1.09045×**,
Fast HEVC **1.15273×**. All rates are within10% of SVT; 45 timed packet hashes,
15 warmup certificates and10 fresh own-decoder reconstructions pass. This
includes seed .1 and the exact CDEF/HEVC copy changes. The older checkpoint
was1.1355×/1.1580×. These are nearby-rate timings, not matched-quality or
whole-suite parity. Evidence:
`work/av1-post-demo-speed/current-fast-reference-native/{summary,verification}.json`.

The experimental HEVC seed .2/ranking-cap1 policy is not adopted: full21 TRAIN
costs+7.48%PSNR/+8.58%V1 BD for5–8% native CPU savings; MEVA V1 costs25.52%.
Smaller seed thresholds also expose losses from cap pruning itself. The parent
bias pilot is also unselected. HEVC now tests a cached-inter early exit that
avoids motion ranking and transform work after checking all three planes.
Fixed .03 saves 1.52% / 3.83% / 5.76% CPU on PP22 / MEVA / crowd (all nine
native pairs faster); three-point V1 costs are .304 / .355 / .617 points.
Full21 TRAIN costs +1.52% PSNR / +1.16% V1 BD on average; worst crowd027
costs +7.98% V1, and crowd-low noise loses2.48V1 points at200kbps. All84 points
are legal and gated. Direct candidate TRAIN versus SVT retains −9.97% V1 BD.
Five native clips now save1.2–5.8% CPU (mean clip median3.08%, all15 pairs
faster). Fixed.03 held-out validation completed70 legal/gated points: PSNR/V1 BD
+.771%/+.011%, no held-out noise loss. Adopted in HEVC Fast as ddb8305;
Default remains off. Browser20cdd65 is deployed and verified.

The AV1 joint UV/luma CDEF candidate is **not selected for promotion**.
TRAIN PSNR/V1 BD improves .356% / 3.525%, but held-out PSNR worsens 11.525%
while V1 improves 1.857%. A static clip has substantial accumulating chroma
error and sampled LPIPS worsens 18.06% despite nearly unchanged V1. The
accepted preset and demo remain unchanged. The fixed four-variant,300-frame
TRAIN experiment isolates the UV model as the main chroma-PSNR problem there.
Strong luma with legacy UV completes full21 TRAIN:−1.53%PSNR/−.95%V1 BD;
body V1+ .97%, worst fixed noise−.61points. Native moderate-QP static costs
1.79% more CPU; body/pan save5.63%/4.02%. Follow-up VAL completed67 legal
points plus one over-cap exclusion: PSNR+.967%/V1−.233%. OTW390 sampled LPIPS remains11.04% worse against a two-point equal-rate
interpolation, so this CDEF policy remains unselected. A TRAIN-only model-scaled
strength cap is the next prototype; accepted AV1 Fast is unchanged.

## Rust decoders and browser demo

Independent Rust decoders decode our streams and other encoders' streams,
natively and in browser WASM, reusing normative reconstruction kernels. None
decodes every valid stream of its codec's main profiles yet: the suites passed
and the gaps (AV1 quantizer matrices / loop-filter deltas /
segment features / odd sizes / switch frames, VVC reserved NAL and layer ids,
VP9 profiles 1 and 3, AV2 10-bit / tiles / reference scaling / monochrome) are
in docs/FAQ.md#conformance and docs/analysis/decoder-compliance-gaps-2026-11-27.md. The AV2 decoder decodes all 30 of 30 foreign test streams
(12 dav2d 8-bit vectors, 18 avmenc v1.0.0 streams) bit-exact against avmdec
v1.0.0 and dav2d (8-bit 4:2:0, one tile per frame;
`docs/handoff/av2.md`). The H.264 decoder is a High and High 10 decoder
(8- to 10-bit 4:2:0/4:0:0 I/P/B and SP/SI, CAVLC and CABAC, FMO/ASO, data
partitioning, field pictures and MBAFF frames): the whole ITU-T H.264.1
suite, 190/190 streams, passes MD5-exact against JM (2026-11-27), the 75
interlaced ones among them; MBAFF frames with slice groups or data
partitioning (Extended only) are not supported
(`tools/ci/h264_conformance.sh`; details in [H.264 handoff](handoff/h264.md),
"Decoder: field pictures" and "Decoder: MBAFF frames").

The static browser demo supports webcam, local video and a built-in scene, with
two independently configured codec/QP/preset/keyframe pipelines. It displays
actual decoded pixels, bitrate, encode/decode wall time and PSNR, and downloads
Annex-B or IVF streams. Each view encodes and decodes in its own pair of workers on
pipelined frames (up to three in flight), so delivered fps follows the slowest
worker, which the page names (2026-11-10, demo-pipeline). Native `nanocodec decode` reads those saved streams. The page was
simplified on 2026-11-15 (demo-simplify): it always runs and restarts itself on any
change, opens on a pre-encoded x264 stream beside nanocodec H.264 matched to it, offers
"Original (uncompressed)" as a version, keeps rarely used settings under Advanced, and
replaces the magnifier with zoom and pan on every view.
Build and usage: `web/README.md`, `crates/nc-cli/README.md`. Validation and
continuation details: `docs/handoff/browser-demo.md`. This completes the initial
subset-decoder/browser integration milestone, not the encoder performance goals.

**Decoder speed: closed (2026-11-13, Mark: focus returns to the encoders).** Final single-threaded decode
time against the reference decoders, at d007869b, on our 720p/1080p streams and third-party streams (ours ÷
reference, x86 / Jetson):
- H.264 vs FFmpeg 0.88–1.00 / 0.77–0.85;
- HEVC vs FFmpeg 0.57–0.94 / 0.72–0.92, and faster than Antare's `hevc.wasm` on all five of their rows;
- AV1 vs dav1d 1.13–1.58 / 1.09–1.43;
- VP9 vs vpxdec 1.32–1.41 / 1.14–1.24 (level with FFmpeg);
- VVC vs VVdeC 0.39–0.47 / 0.63–0.70;
- AV2 vs avmdec 0.31–0.39.

WASM decode takes 1.2–2.1x native. Table: [wasm-speed.md](results/wasm-speed.md#decoder-close-out-2026-11-13-dec-winddown).
What landed at the close, the parked VP9 token-setup branch, rejected ideas and ranked open items (AV1
third-party tools first) are in [wasm-perf handoff](handoff/wasm-perf.md#decoder-speed-close-out-dec-winddown-2026-11-13).

## Realtime bitrate control

The shared engine now supports frame-level target-bitrate control for all three
codecs: current-frame complexity, separate key/inter rate models, packet-size
feedback, a peak-rate buffer, actual-QP bounds and inter-frame QP smoothing.
Targets can change without restarting references; keyframes can be requested.
Fixed-QP mode remains byte-identical. The CLI exposes bitrate/buffer/peak/QP
controls and per-frame logs; the browser defaults both panels to 500 kbps.
This is one-pass control without filler, dropped frames or re-encoding. Buffer
and unattainable-target events are reported. See `docs/handoff/rate-control.md`.

2026-11-08 rate-control agent: `nceval.cbr` scores CBR as achieved-rate BD
(PSNR-YUV, VMAF v1, worst-1%), with rate error, strict-CBR overruns and
flicker. Gated baseline CBR vs own CQP: AV1 +32%/+17%, H.264 +11%/+7%, HEVC
+10%/+6% (PSNR/VMAF), almost entirely on static/lowlight, where the
fixed-budget key is coarser than the following P frames. AV1 CBR vs SVT M12
rtc CBR: +1.2%/−1.7%. Landed, default off and byte-identical: QP cadence,
key-level floor (`rate.key_level_offset`), first-key scale, and the
`LayerPosition` rate-control interface. Screened candidate (key6 + static-scaled
4-frame cadence) vs base CBR, PSNR BD: GOP 60 −7.4/−6.0/−8.6%, GOP 300
−4.2/−5.1/−4.8%, single-key 1200 frames −3.6/−8.9/−3.9% (H.264/HEVC/AV1).
Gated VMAF confirmation is pending (eval throughput).
Since then (all landed): keycad default, first-key scale 2.5, CBR layer
ladder 0.35, block-QP accounting hook + per-block λ (exact), loan-aware CBR
rate error (`loan_adjusted_rate_error`). Variance AQ and drift refinement
were rejected. L3 vs flat CBR on static content is a tie, because flat CBR
already carries the QP cadence. Details: docs/handoff/rate-control.md.

Fixed QP now uses the same 4-frame QP cadence by default
(`rate.cadence_fixed_qp` 1): full-length single-key BD (PSNR/VMAF) H.264
−4.3/−3.9%, HEVC −5.2/−5.7%, AV1 −3.4/−3.7%. **QP-to-rate shift:** a given
`--qp` now spends 2–12% more bits (base frames are finer), so anything that
maps a QP to a bitrate (demo presets, QP grids calibrated before this change)
sees more bits; `rate.cadence_fixed_qp=0` restores the old flat behaviour.

CBR targets are now ceilings (Mark: "we don't want to waste bits encoding
noise"). `rate.min_refinement_gain` (0.1 screened; reverted to off after the
long-GOP check: unbounded climb, chirla 1800 f VMAF 92 -> 71) measures online whether
finer inter frames still buy luma PSNR (regression over the QP cadence) and
stops refining when they do not; the underspend is banked for at most one
buffer. Static/lowlight CBR set BD (PSNR/VMAF): H.264 −5.3/−2.8%, HEVC
−16.1/−11.9%, AV1 −11.1/−7.1% (homes390 −31..−46%); TRAIN neutral. Only
overshoot is a rate error (`nceval.cbr` `over` columns). `rate.max_quality_qp`
(absolute finest step, H.264-QP equivalent) exists, default off pending a screen.

## Noise-aware AV1 chroma allocation

AV1 now defaults to a −24 chroma qindex offset that fades to zero at analyzed
noise sigma2. On the original TRAIN natural15, mean PSNR/VMAF-v1 BD-rate improves
7.77%/6.28% versus the prior default. Held-out natural10 improves7.13%/11.31%;
the VMAF median improvement is7.09% and all10 improve VMAF. Airport regresses
PSNR3.29%, and a saturated static curve inflates the VMAF mean. Protected noise
families retain old output; current native360p CBR cost is effectively neutral.
Historical fast candidate presets retain their measured0/0 chroma settings.
See `docs/handoff/av1.md` for scope, gates, reuse and remaining reference gaps.

## AV1 film grain (experimental, off by default)

`grain.enable=1` measures the texture coding removed (source against the
reconstruction on smooth blocks) and signals AV1 film grain. It is gated to
content that lost a lot of it, and the output is exact with dav1d, aomdec and
our decoder. The look is mixed: better water spray, noisier clean skies.
VMAF v0.6.1 drops 2 to 4. Encoder Jetson CPU +1.4 to 2.6%. Decoder synthesis
now streams reusable stripes through shared AVX2/NEON/SIMD128 row kernels:
Jetson grain overhead fell from 171–191% to 29–32% on two 90-frame clips;
host 12-frame checks show 18–19%. Grain-disabled instruction counts are unchanged
within noise. All three ISAs pass 1,071,752 checkasm cases and 80 independent
film-grain fixtures; full outputs match dav1d/aomdec. Grain remains an optional
quality feature; the nceval grain/reconstruction gate still needs its separate
support. See `docs/handoff/av1-grain.md`.

## AV1 fast preset

Since ad3a648 Fast pins the engine sub-pel margins, no cheap-vector
refinement and no inter transform split against the quality-first Default
(byte-identical to before); the numbers below compare with the older Default.

`--codec av1 --preset fast` and the browser Fast option combine the measured early
residual controls with adaptive chroma−24/scale2. Supported12 VAL costs
+5.31% PSNR/+3.45% VMAF-v1 BD-rate versus the current adaptive default;
airport and homes390 have larger quality costs. Three paired150f720p native
runs save13.42% bodycam/16.67% crowd CPU versus current default at the same QPs
(rates within1%; not matched quality). Noise losses from the old fast
policy remain. This is an optional speed/quality tradeoff. Historical candidates
retain0/0 chroma. Details: `docs/handoff/av1-fast.md`.

## Overnight continuation

Broad quality evaluation is complete on28 independent sources, with four paired
1080p variants reported separately. All comparisons have reliable overlap;
726 VMAF points passed decoder gates and source-rate limits. Frozen081caa7 results:

| Encoder vs SVT M12 RTC | PSNR BD-rate | VMAF v1 BD-rate |
| --- | ---: | ---: |
| HEVC default | -2.26% | -7.34% |
| AV1 default | +13.73% | +6.94% |
| AV1 joint-fast | +18.32% | +6.89% |

These are quality results, not CPU parity. The remaining20-source native CPU
screen uses the frozen binaries, one timed round, and existing quality-grid QPs
chosen jointly for nearby rates. Results are provisional; rate mismatches are
reported. No new calibration grid or repeated quality scoring is needed.

Optional HEVC packed16/32 row transforms and fractional pre-transform zero
threshold are integrated as1f09abd/c864082; defaults remain off/1. Workspace
tests, host/ARM/WASM lint, host/WASM checkasm and release build pass. Packed
NEON tests also pass. The combined control(scale2,packed16+32,SAOrow4) saves
12.71% bodycam/8.97% crowd native CPU in three pairs. Across21 TRAIN clips,
15-natural PSNR/VMAF BD-rate costs are+0.81%/+0.84%; all classes below3%.
Noise losses are disclosed in the handoff; this is not a no-loss claim.
`--codec hevc --preset fast` now selects this control. Supported12 VAL costs
+1.85% PSNR/+1.58% VMAF BD-rate versus default, while remaining
-5.22%/-11.24% versus SVT overall. Static-class costs are+4.67%/+3.85%,
with one clip+9.84%/+9.21%; worst noise best PSNR loses0.153dB and
fixed-rate VMAF0.271points. These are explicit tradeoffs, not a3%class-guard
pass. Default encoding is unchanged. Compiled preset/default streams and
reconstructions match their prior two-decoder certificates on two150-frame clips.

The fractional joint search (scale1–4, SAO rows2/4, packed16/32) completed
24 trials. Finalists2/1/23 have natural5 VMAF BD-rate costs +0.061%/+1.429%/
+0.955%, versus the adopted control's +0.702%. The aggressive diagnostic21
costs +11.987%. No new preset was selected; broader validation of worthwhile
survivors is deferred while realtime bitrate control is completed.
See `docs/handoff/overnight.md` for live identities and evidence paths.

Latest AV1 integration b19f0d1/bb7439b scans sparse coefficient blocks forward
using their known nonzero count. Three native pairs save1.79% bodycam and0.92%
crowd CPU, all pairs positive and byte-identical.47 integrated AV1 tests and
agent host/ARM/WASM lint pass. Evidence: `motion-agent/av1-sparse-eob/`.
The named cutoff only selects equivalent scan directions, not coding policy.

HEVC integration bb8cfde accumulates the absolute residual sum during SIMD
subtraction, removing a second pass without changing output. Three native pairs
save0.74% bodycam and0.87% crowd CPU, all pairs positive. Host instructions
fall2.62%/2.40%; independent review, integrated workspace tests, three-target
lint, native NEON53720 and WASM268600 checkasm cases pass. Evidence:
`hevc-residual-sad/`. Optional approximate HEVC rows are integrated; preset validation is ongoing.

Earlier AV1 integration a356aa8 reuses the quantizer's nonzero count to avoid
redundant EOB scans. Three native pairs save1.34% crowd CPU; body is near-neutral
(-0.19%). Four natural exact stream/reconstruction checks,47 tests and strict
host/ARM/WASM lint pass. No quality change. Evidence:
`motion-agent/av1-quant-count/`. These gains are separate from the earlier clears.

The preceding integration removes five redundant AV1 coefficient clears when EOB
is zero. Output is unchanged. Three paired native fast-preset runs save0.57%
bodycam CPU; crowd is essentially flat(-0.11%, noisy). Host instruction counts
fall4.68%/2.04%; these are not native CPU gains.47 AV1 tests and strict
host/ARM/WASM lint pass. Evidence: motion-agent/av1-lazy-coeff-clear/.

Earlier integration includes exact AV1 winning-prediction reuse and CDEF tap
specialization, HEVC winning-prediction reuse, plus optional transform-RD controls. HEVC now defaults to the validated
selective-TU threshold0.5 and SAO row step2.
Prediction reuse saves4.23%/0.13% native default CPU (bodycam/crowd) and
4.51%/0.83% with the AV1 fast candidate; outputs are identical. Separate CDEF
measurements save1.32% crowd CPU with0.19% bodycam overhead; do not add gains.

Earlier supported12 VAL comparisons use10 natural clips, up to300frames,
GOP10s/TL1, full-frame VMAF v1, source-rate caps and independent decoder gates.
Negative BD-rate means fewer bits than SVT M12 RTC at equal metric quality.

| Encoder/settings | PSNR-YUV BD-rate vs SVT | VMAF v1 BD-rate vs SVT |
|---|---:|---:|
| AV1 default | +16.537% | +8.021% |
| AV1 `candidates/av1-joint-fast` | +20.910% | +10.660% |
| HEVC default (selective TU0.5 + SAO row2) | -6.421% | -12.253% |

HEVC beats SVT on these aggregate quality measures, but its bodycam V1 class
remains+9.644%. Its main remaining gap is CPU. These use a different cohort and
metric from the historical quick table below, not a before/after quality gain.
AV1 fast loses2.229% V1 BD-rate versus our default; it is a disclosed speed
tradeoff, not a quality-preserving default.

Latest measured native candidate CPU (bodycam/crowd): AV1 fast+exact cache
13.600/18.193ms; HEVC default plus exact cache17.916/20.710ms. Nearby-rate
SVT is9.074/12.999ms: these are not matched-quality timings. HEVC joint-fast
saves17.53%/12.82% versus its paired prior default. Completed held-out VAL
improves PSNR BD0.562% and V1 BD1.648% versus that prior default. Bodycam
V1 BD regresses2.341%; high-noise400kbps loses0.246 V1 points. These are
disclosed tradeoffs, not improvements on every clip. The AV1 timing
predates CDEF specialization. HEVC cache alone saves1.89%/0.57% in five
paired runs with identical outputs. Both CPU comparisons cover only two clips;
the expanded28-source/32-variant quality set is running. Broad CPU results
remain partial and frozen to the earlier081caa7 binary.
Reference CPU parity remains unmet.

Evidence: external `work/overnight/reference-val-v1/`,
`cdef-agent/joint-v1-val/summary-svt.json`,
`hevc-select-tu-agent/val-050/baseline-vs-svt.json`,
`motion-agent/prediction-cache/native/`, `hevc-selector-sao-joint/`, and
`hevc-selector-sao-val/interim-joint/summary.json`.

Current evidence and live jobs: `docs/handoff/overnight.md`. The actual-rate
cap is enforced throughout evaluation; TEST remains sealed. The user requests
measured speed/PSNR/VMAF tradeoffs, including approximate early exits and joint
threshold tuning. Exact equivalence is useful, not an optimization requirement;
bitstream conformance and decoder/reconstruction agreement remain mandatory.

New quality measurements use pinned VMAF v1.0.16_3d0h with aspect-preserving
1080p/10-bit display preprocessing and all-frame scoring. Model, preprocessing,
and actual ffmpeg build are fingerprinted; `-vmaf-v1` result namespaces preserve
legacy curves. MS-SSIM is explicit/shortlist-only, with occasional LPIPS diagnostics.
The historical quick table below uses **legacy VMAF v0.6.1NEG**, not v1.
The migration passes56 Python tests plus13 subtests. Current AV1/HEVC threshold
and transform experiments are measuring fresh v1 baselines.

**H.264 vs openh264-baseline, full VAL, native VMAF v1 (2026-11-08,
head a019f6c):** overall −29.1% PSNR-YUV / −36.4% VMAF v1, every class
winning (details in `handoff/h264-vs-openh264.md`):

| Class | PSNR-YUV | VMAF v1 |
|---|---|---|
| bodycam (n=1) | −17.4% | −31.5% |
| crowd | −19.5% | −28.0% |
| lowlight | −16.2% | −30.0% |
| pan | −24.1% | −29.2% |
| static | −51.3% | −52.7% |
| **overall** | **−29.1%** | **−36.4%** |

Fresh default comparison: five natural clips,150 frames,10-second GOP,
all clips reliable for both metrics, actual source/2 bitrate caps, every stream
independently decoder-gated. This is a descriptive quick comparison, not full VAL.

| Codec | Reference | PSNR-YUV BD-rate | VMAF-NEG BD-rate |
|---|---|---:|---:|
| AV1 | SVT M12 RTC | +9.74% | +2.71% |
| HEVC | SVT M12 RTC | +3.77% | +12.34% |
| H.264 | OpenH264 baseline | -11.36% | -22.07% |

Frozen5154b1c defaults; later exact speed changes preserve these streams.
Evidence: external `work/overnight/reference-refresh/report-coverage.json`.

Native Jetson combined default v7 timing is complete: five alternating300-frame
pairs per clip, pinned1.728GHz core, identical streams and decoder gates.
Historical v7 CPU ms/frame (bodycam/crowd): H.2647.569/11.700, HEVC22.207/24.065,
AV1 18.806/22.109. Within this paired batch, reductions versus v5 are
H.2640.25%/0.45%, HEVC2.09%/0.98%, AV1 9.09%/6.17%.
Compared across batches against the earlier04e61f2 checkpoint, reductions are
H.2640.95%/3.65%, HEVC14.40%/9.95%, AV1 14.79%/11.22%.
These compare measured combined builds; isolated gains are not added.
All six stream hashes match across batches. The latest protocol validates both
preflight streams independently and certifies every timed output against its
preflight hash, avoiding redundant decoding between identical timed outputs.
Reference targets remain unmet; nearby-rate reference CPU ms/frame are
OpenH2646.74/8.66 and SVT M12 9.07/~13.0, not matched-quality comparisons.
Full ARM workspace tests/lint/checkasm and combined-feature gates pass.
Evidence: external `work/overnight/native-integrated-v{5,7}-timing.json`.

Historical standalone row2 SAO statistics saved native CPU5.86%/4.93%
(current HEVC `fast` also includes selective TU0.5):
(bodycam/crowd), with bitrate changes below0.3%. Supported VAL BD-rate costs
+0.339% PSNR/+0.504% VMAF; worst best-noise PSNR -0.033dB VAL/-0.198dB
TRAIN. This is an explicit speed-quality tradeoff, not a strict no-loss pass.

EOB-dispatched sparse AV1 inverse kernels are integrated: native CPU
-6.53% bodycam/-2.98% crowd versus the preceding exact build, identical streams.
Host instructions -0.91%; independent full-scalar comparisons, ARM263400
checkasm cases and host/WASM stream+reconstruction parity pass. Current
native default AV1 bodycam/crowd costs19.21/22.78ms per frame at326/932kbps;
SVT M12 nearby-rate reference remains about9.07/13.0ms. Timing uses full
preflight decoder/reconstruction gates and exact-byte certificates per timed output.

Optional quality presets now include local CDEF and the source-correct motion
walk. The walk improves supported VAL by1.62% PSNR/1.31% VMAF, with unchanged
noise curves but more instructions. Stronger noise-adaptive CDEF improves
full TRAIN by2.25%/1.41% at+.29% instructions, but fails held-out VAL:
static-class PSNR/VMAF regress6.75%/4.35%; overall-.70%/+.61%. The earlier
local CDEF preset remains better validated; the stronger setting is not promoted.
It preserves the prior local CDEF noise curves, including the disclosed
-0.0099dB TRAIN exception. No default quality change is claimed.

Tunable H.264 residual skipping, AV1 pre-transform skipping, HEVC column thresholds and sampled SAO
are integrated, with original behavior as defaults. Joint32-trial AV1 and
HEVC studies are active on15 natural+6 noise TRAIN clips. Noise-report mode
retains explicit losses alongside the original strict guard status; it does
not silently call a tradeoff guard-passed. Bounded/categorical domains and
seed/binary hashes are recorded.39 evaluation tests and11 subtests pass.

Earlier AV1 search was stopped at47 COMPLETE/25 FAIL, not100 completed;
its frozen results remain separate from these new studies. The TRAIN-selected
H.264 balanced set is available explicitly as `--preset h264-balanced`:
full VAL natural BD-rate -14.51% PSNR/-12.56% VMAF, current GOP300
instructions -11.66%. It is an explicit tradeoff: one best-measured noise PSNR
point loses0.0356dB (at different rates), although both noise clips improve
both metrics at fixed200/400kbps. The strict no-loss guard remains failed;
defaults are unchanged. New skip-threshold combinations are still under evaluation.

## Decisions so far

- Language: Rust workspace, maintained only by AI.
- Codecs: H.264, HEVC and AV1. EVC was rejected.
- Bitstreams are strictly conformant.
- Live camera input: no scene cuts, no slices, frame-level resilience.
- **SVT-AV1 M12 `--rtc` is the primary guide and bar.** Reach rough parity first, then improve.
- Motion estimation follows SVT's design.
- Noise is removed, not reproduced.
- 720p30 is the main operating point; intra period 2–15 s.
- Anchors: openh264-baseline (the bar) and openh264-high; SVT M12/M13 as reference lines.
- **Heuristics are registered parameters,** tuned jointly by multi-objective search on TRAIN and validated on VAL. TEST is sealed.
- Changes are adopted only if both PSNR-YUV and VMAF-NEG hold.

## Measured anchor facts (720p30)

- **SVT M12:** about −49% BD (PSNR-YUV) vs openh264-baseline, at 1.24–1.65× its CPU (PC and Jetson); −43% at 360p.
- **Jetson single core, SVT M12:** about 10.5 ms/frame at 720p, 20–31 ms at 1080p, 48–74 ms at 5 MP.
- **openh264-baseline:** about 7.2 ms/frame on the Jetson at 720p; 44.3M instructions/frame on crowd, QP 36 (P frames 41.1M).

## Historical comparison (quick suite, 10 s IP; official harness unless noted)

The table predates strict actual-rate filtering; retain it for provenance.
Read-only capped reanalysis gives AV1 +30.0% PSNR / +4.2% VMAF-NEG and HEVC
−6.4% / +8.1% against SVT M12. Fresh capped sweeps remain the acceptance
standard; historical broad fixed-QP screens do not establish legal-domain
quality gains.

| Codec | Compression | Speed |
|---|---|---|
| HEVC | **beats SVT M12 on PSNR** (−7.7% at c7f19fd). VMAF-NEG +12.6% → about +8% with the dead-zone and shaving change (954ad5e, fast check). Tuned preset `presets/hevc-better.toml` (p69): a further −4.0% PSNR / −3.5% VMAF on VAL | ~125M instr per P frame; ~2.3× SVT wall time on the PC |
| AV1 | +31.9% PSNR / +4.2% VMAF-NEG vs SVT M12 (c7f19fd). Crowd at parity, bodycam/low-light behind | ~114–120M instr/frame (SVT 57M) |
| H.264 | −8.7% vs openh264-baseline | P frames 59M vs openh264 41M (1.44×); Jetson wall time 1.18× bodycam, 1.53× crowd |

## Why AV1 trails SVT (docs/analysis/av1-vs-svt.md)

At equal size, SVT spends its bits on prediction: NEW vectors on 3× our area, more skip, a better keyframe. That lets it run a finer base qindex, and its better references compound over the clip.

- **The nonzero sub-pel margin matters:** `decision.subpel_move_bias_nonzero=1.0` improves both metrics, at about 7% extra AV1 P instructions. It remains optional while joint tuning seeks a better trade-off.
- **Our keyframes need better partition/chroma decisions.** SVT M12 also uses DC-only luma, confirmed by source and saved-stream inspection. Optional broader luma modes are an additional experiment; CfL is a missing SVT tool. Engine intra planning is `planner.intra_plan`, but the unrestricted small-block experiment regresses crowd/bodycam.
- **No 4-frame effort cadence:** `decision.base_period`, `decision.base_lambda_scale`.
- **CDEF uses one strength per frame, not per superblock.**
- **Ruled out:** chroma QP, NEW pricing, skip margin.

## In flight

See `docs/handoff/overnight.md` for active sessions, frozen binaries,
experiments, measurements and next steps. Earlier work-area handoffs retain
historical results; the overnight log records the current continuation.

## Next after that

1. Land whichever engine changes hold (both metrics, all codecs).
2. AV1: CfL and measured intra partition planning; optional broader luma modes; per-superblock CDEF; investigate unaccounted coding bits.
3. H.264: validate the joint-search result on VAL; lighter analysis. Fused per-MB transforms and quantisation are already landed.
4. HEVC speed: predict all-zero TUs; SAO cost.
5. Official sweep on the full main set. Run the TEST split at the parity milestone.
6. Done since this list was written (2026-11-27 check): LTR, intra refresh, the feedback API and the C API.
   Row-level rate correction, spatial/temporal AQ and cyclic refresh: check the handoff notes before starting;
   in-frame rate control and several AQ modes exist.

## Harness gotchas

- Results are keyed by a fingerprint of the binary and the clip, so rebuilding invalidates them. Measure your own build (`NC_NANOCODEC_BIN`).
- Disk guard: the work directory has a 100 GiB budget and 200 GiB must stay free.
- SVT needs `--rtc 1`. kvazaar needs `--no-bipred`. aomenc needs `--disable-warning-prompt`.
- BD-rate on synthetic-noise clips is meaningless; use best-quality and fixed-rate quality instead.
- Instruction counts are the reliable speed proxy on a loaded PC. Timing goes on the idle Jetson.

## VP9 and AV2 objectives (2026-11-08)

- AV2 must be no worse than our own AV1: BD <= 0 vs nanocodec-av1 (same preset class).
- VP9 should be similar to our own HEVC: BD ~ 0 vs nanocodec-hevc.
- CPU (assumption until Mark decides): the counterpart's bar, i.e. AV2 <= SVT M12
  --rtc like AV1, VP9 like HEVC.
- AV2 CPU target (Mark, 2026-11-09): AV2 <= ~1.2x our AV1 Default's CPU,
  rate-matched (same CBR target), Jetson and x86 weighted 2:1. The format's
  inherent extra cost (entropy contexts, longer deblock) is about 10-20%;
  anything beyond that is implementation debt (trial coding of blocks that
  end up skipped, large-transform work, copies, rate-estimate writes).
  Baseline at 6c8529bf (crowd_mot17_09 720p CBR, 150 f Jetson core 3 / 60 f
  x86 callgrind): Jetson 1.71x / 1.70x / 1.67x and x86 1.80x / 1.78x / 1.68x
  at 300 / 600 / 1200 kbps, weighted ~1.72x; at 1227521a Jetson 1.65x /
  1.68x / 1.66x, x86 1.73x / 1.75x / 1.69x, weighted ~1.69x; at 8c3c2cc1
  ~1.57x vs AV1 without trellis (like for like), ~1.38x vs AV1 Default
  (which runs a P-frame trellis since cdd7bfba). AV2 Default now runs a
  winner-only P-frame trellis too (+14.9% x86 P instructions at CBR 600,
  +10.8% Jetson; J_real TRAIN quality −3.3% / −3.0%;
  docs/handoff/trellis.md). At 1ef2e867 (rate-matched, Jetson 150 f /
  x86 callgrind 60 f, CBR 300/600/1200): vs AV1 Default Jetson 1.59 /
  1.61 / 1.59, x86 1.60 / 1.62 / 1.60 (~1.60x weighted; the like-for-like
  figure now that both Defaults run a trellis); both with quant.trellis=0
  Jetson 1.55 / 1.57 / 1.55, x86 1.57 / 1.60 / 1.55 (~1.56x). Quality vs our AV1 (J_real board, VAL): +2.4% at 1ef2e867
  (chroma RD by step, key DC delta), from +3.9% at f5bad49d; +0.9% at
  bb2e8022 (adaptive chroma weight); −0.0% at 962cb1d9 (key floor
  offset 3 and first-key boost 3: periodic pulse and static worst-1%
  fixed; guards left: lowlight class +6.1%, pan worst-1% NEG +6.0%,
  lowlight worst-1%). CPU (exact cuts only; coordinator: no quality
  trade): Jetson 1.42 / 1.46 / 1.48, x86 1.39 / 1.42 / 1.42 (~1.44x
  weighted, from ~1.52x at 962cb1d9) after the cheaper coefficient walk
  (level statistics kept from quantization, frozen estimates priced from
  the live models, shared chroma estimate, in-place transforms).
  Remaining P-frame gap vs AV1 is spread (copies, quantizer/trellis,
  deblock, SSE, walk, CDEF each 3-15M of 52M). Progress:
  docs/handoff/av2.md "CPU target".
- VP9 presets (coordinator, 2026-11-09): Default is the quality point (J_real
  vs our HEVC Default, k 0.1), at ~1.6x HEVC Default CPU for now (Jetson
  4.09 s vs 2.47 s at 20d0133, crowd 150 f). VP9 Fast (presets/vp9/fast.toml,
  board row vs nanocodec-hevc@fast) is the speed point, judged at k 0.6:
  CPU <= ~1.4x our HEVC Fast (Jetson:x86 weighted 2:1) and J_real vs HEVC
  Fast with no class guard failing; Default >= 1.5x Fast. At 4b30e6d Fast is
  1.87x HEVC Fast on the Jetson (3.54 s vs 1.89 s): the Fast bar is unmet.
  Parameter levers reaching ~1.4x cost +13-15% J_real quality with every
  class guard tripped. After the exact cuts and the quality-safe Fast levers
  (040bb80; crowd 150 f Jetson / 30 f x86 callgrind, weighted 2:1): VP9
  Default / HEVC Default 1.54x / 1.53x (weighted 1.54x), VP9 Fast / HEVC Fast
  1.65x / 2.13x (1.81x), VP9 Default / VP9 Fast 1.34x / 1.18x. The remaining
  gap is algorithmic (transform-size trials, the three-filter interpolation
  choice, VP9's wider loop filter, key-frame search), not missing SIMD: VP9
  MC, loop filter and transforms all have AVX2/NEON kernels. Fast bar under
  review with Mark (docs/handoff/vp9.md).
- VP9 quality vs our HEVC (7f6308f, HEVC with its trellis): J_real -0.2% full /
  -1.3% low, so VP9 meets "about equal to our HEVC" on average, but it fails the
  crowd (+5.7 / +4.0%) and lowlight (+8.2 / +5.0%) class guards. That gap is the
  format (HEVC's within-frame CABAC adaptation, SAO, RD inter transform trees),
  less the VP9 trellis (69ef77a, quality -1.3%, crowd -2.1%, lowlight -2.0%,
  which narrows but does not close it); VP9's first key is on its budget (HEVC's
  undershoots it). No VP9 decision tuning closes it (docs/handoff/vp9.md).
- Tracked by the scoreboard's VP9 and AV2 rows below. VP9/AV2 reject --intra-refresh for
  now and are not in the C ABI.

## VVC objectives (Mark, 2026-11-09)

- Quality: VVC vs our own HEVC Default on J_real <= 0 at first (no worse),
  aiming for <= -10% as its tools mature.
- CPU: <= ~1.3x our HEVC Default's CPU, rate-matched (same CBR target), Jetson
  and x86 weighted 2:1.
- Decoder: bit-exact with the external VVC decoders (FFmpeg native vvc and
  VVdeC) on our own streams; Main 10 (8- and 10-bit) on foreign streams since
  2026-11-16 (226/226 official vvc-v1 streams since 2026-11-18).
- Baseline (J_real board, 772bc055, VAL natural 150 f, full gate with pinned VVdeC):
  **J_real +40.7%** vs our HEVC Default (J full +41.6%, J low +39.7%; PSNR-YUV +56.3%,
  VMAF NEG +20.3%, MS-SSIM +54.8%), worse on every class (bodycam worst, +57.7%);
  VVC misses 8 of the lowest rungs (overshoot) that HEVC meets. Page:
  `~/nanocodec-data/reports/realboard-2026-11-09-1041.md`. CPU not yet measured.
- After the vvc-next landing 0c19d3be (rate model to QP 63, dead zones, chroma
  QP table +3, two merge candidates, CPU work; docs/handoff/vvc.md):
  **J_real +17.5%** (PSNR-YUV +27.6%, NEG +10.6%, MS-SSIM +17.4%), no
  rate-invalid points, overruns 34 vs HEVC 95. Page
  `~/nanocodec-data/reports/realboard-2026-11-09-1811.md`. CPU: Jetson
  3.4x (crowd) / 4.1x (bodycam) HEVC Default, rate-matched (bar 1.3x).
- 2026-11-10 at a717f2a1 (SAO merges, chroma QP offset 0, CTU 64, AMVR,
  periodic keys at 0.7 boost, a jointly tuned Default point; docs/handoff/vvc.md):
  **J_real -0.75%** (J full -0.3%, J low -1.2%; PSNR-YUV -0.1%, NEG -1.0%,
  MS-SSIM +0.2%; worst-1% Y -8.5%, NEG -5.2%; periodic pulse -0.28 dB); pan
  -7.8%, crowd -4.9%, bodycam +2.0%, lowlight +3.0%, static +4.2%. First
  objective (<= 0) met. Page `~/nanocodec-data/reports/realboard-2026-11-10-0117.md`.
- 2026-11-10 (vvc-quality2): the trellis is in VVC Default (P pictures, key
  pictures at half λ, luma only; exact speed-ups first): VAL screen vs the
  previous Default J_real -2.4% (quality -3.65%, NEG -5.0%, static -6.4%,
  lowlight -3.0%, bodycam -3.7%; dCPU host +23%, Jetson +7%). ALF stays off
  (coordinator: break-even at k 0.1). Board at 87ae906c: **J_real -4.3%**
  vs HEVC Default (J full -3.9%, J low -4.6%; PSNR-YUV -3.3%, NEG -5.9%,
  MS-SSIM -2.4%; worst-1% Y -8.8%; periodic pulse -0.16 dB); pan
  -10.7/-11.9, crowd -5.7/-6.7, static -1.8/-2.4, bodycam -1.9/-1.8,
  lowlight +0.7/-0.4. Page `~/nanocodec-data/reports/realboard-2026-11-10-0446.md`.
- Tracked by the scoreboard's VVC row (bar: nanocodec-hevc Default, registered in
  `eval/nceval/rows.py`). Experimental subset: one layer, no
  temporal layers, not in the C ABI. Review and landing:
  docs/handoff/vvc-review.md.

<!-- realboard:begin -->
## Primary scoreboard: J_real (2026-11-09 05:09; build 58b3314)

The primary scoreboard since 2026-11-09 (docs/PROCEDURES.md "Adoption rule:
J_real"): VAL natural, 150 frames, CBR ladder 150/300/600/1200 kbps at 720p30,
each encoder in its own real-time rate control, full gate. Class-balanced
BD-rate on achieved-rate curves (negative = fewer bits than the anchor).
J = mean of PSNR-YUV, VMAF NEG and MS-SSIM BD; J_real = (J full + J low) / 2.
Full page: `~/nanocodec-data/reports/realboard-2026-11-09-0509.md`
(`python3 -m nceval.realuse board`; context rows vs x264/x265 are on the page).

| Codec | Preset | Anchor | J_real | J full | J low | VMAF NEG | MS-SSIM | VMAF v1 | worst-1% Y | Δflicker | Guards | non-compliant pts (ours / anchor) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| h264 | Default | openh264 RC | -21.2% | -22.1% | -20.4% | -27.1% | -15.4% | -30.2% | -14.1% | +0.19 dB | static low-rate (anchor non-compliant), flicker | 0 / 15 |
| hevc | Default | SVT M12 CBR | -11.7% | -11.8% | -11.5% | -0.3% | -18.4% | -24.4% | -38.5% | +0.01 dB | none | 0 / 1 |
| hevc | Fast | SVT M12 CBR | -9.1% | -9.5% | -8.6% | +1.2% | -15.0% | -21.1% | -36.0% | +0.02 dB | none | 0 / 1 |
| av1 | Default | SVT M12 CBR | -12.0% | -11.7% | -12.3% | -4.9% | -11.2% | -24.1% | -35.5% | +0.01 dB | none | 0 / 1 |
| av1 | Fast | SVT M12 CBR | -9.9% | -9.6% | -10.2% | -6.4% | -9.0% | -21.2% | -33.0% | +0.03 dB | none | 0 / 1 |
| vp9 | Default | our HEVC | +1.6% | +0.6% | +2.6% | -2.8% | +7.5% | +11.7% | +0.4% | -0.02 dB | pan/crowd/lowlight classes, periodic key | 0 / 0 |
| av2 | Default | our AV1 | -7.9% | -8.5% | -7.3% | -6.9% | -17.1% | +25.0% | -11.0% | +0.08 dB | flicker | 0 / 0 |

- AV2: the flicker guard is already fixed after this build (d0e3304: Δflicker
  +0.02 dB, J_real −6.9% vs our AV1; `realboard-2026-11-09-0502.md`).
- Open weaknesses: VMAF NEG ~0 vs SVT for HEVC (the VMAF v1 lead is mostly
  enhancement gain NEG removes); HEVC vs x265 on pan (J full +3.4 %, Fast
  +8.3 %) with NEG +12..15 % on pan and lowlight; H.264 flicker (+0.2 dB on
  10/11 clips) and bodycam vs x264 (+4.7 %); pan key pulse +3..4 dB vs SVT;
  lowlight flicker +0.14..0.18 dB vs SVT; VP9 motion classes.
<!-- realboard:end -->

## Secondary scoreboard: fixed-QP proxy

The fixed-QP board below (`python3 -m nceval scoreboard`, rewritten between its
markers) is secondary: it credits temporal QP cadence and plain VMAF. Use it
for CPU columns and quick trends, not for standing against the bars.

<!-- scoreboard:begin -->
## Scoreboard (2026-11-08 23:50; VAL-150, native VMAF v1, full gate)

| Codec | Preset | Anchor | PSNR | VMAF | bodycam | crowd | lowlight | pan | static | P / key instr. (M) | Jetson ratio | Worst clip |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| h264 | Default | openh264-baseline | -27.3% | -33.9% | -18.8% / -31.0% | -22.3% / -29.4% | -20.1% / -32.7% | -26.3% / -30.0% | -48.8% / -44.9% | 64.8 / 216.7 | 1.15x (4 clips, 2026-11-08) | crowd_mot20_06 -18.6% |
| hevc | Default | svtav1-m12 | -12.9% | -16.5% | -17.4% / -7.5% | -13.8% / -21.8% | -12.3% / -14.4% | -16.4% / -22.1% | -7.5% / -16.5% | 96.7 / 361.8 | 1.20x (3 clips, 2026-11-08) | static_otw_homes390 +0.5% |
| hevc | Fast | svtav1-m12 | -12.1% | -16.1% | -17.0% / -9.1% | -12.8% / -21.4% | -9.7% / -16.5% | -16.6% / -22.8% | -6.9% / -12.6% | 94.1 / 362.0 | 1.15x (3 clips, 2026-11-08) | static_otw_homes390 +7.6% |
| av1 | Default | svtav1-m12 | -13.4% | -20.3% | -8.1% / -11.0% | -14.6% / -16.1% | -7.5% / -19.9% | -22.1% / -19.6% | -14.1% / -27.0% | 84.3 / 925.1 | 1.25x (3 clips, 2026-11-08) | lowlight_bdd_00ce95b0 -10.7% |
| av1 | Fast | svtav1-m12 | -11.6% | -17.6% | -0.5% / -9.4% | -8.4% / -12.2% | -2.5% / -17.4% | -21.5% / -21.5% | -20.7% / -24.0% | 82.3 / 902.3 | 1.21x (3 clips, 2026-11-08) | bodycam_airport +2.1% |
| vp9 | Default | nanocodec-hevc | +5.1% | +7.3% | +17.1% / +18.3% | +8.4% / +34.0% | +2.6% / +7.0% | +1.2% / +12.7% | -2.0% / -12.5% | 379.4 / 1651.5 | n/a | bodycam_airport +30.1% |
| av2 | Default | nanocodec-av1 | +39.6% | +69.9% | +4.3% / +13.4% | +30.8% / +58.1% | -0.0% / +16.2% | +38.0% / +50.0% | +84.2% / +158.0% | 304.4 / 1811.5 | n/a | static_otw_homes390 +249.4% |

BD-rate is vs the anchor (negative = fewer bits); per-class cells are PSNR / VMAF. Instructions: callgrind, host, per P and per key frame on crowd_mot17_09, bodycam_bc1. Jetson: geometric mean of the latest batch of per-clip native-time ratios in the timing log.

Build: variance-integration 40b21e1 (includes AV2 any-even-size d19688b and the 64x64 largest-leaf default 4f9f766). Every point passed the full standard-decoder gate. Instruction counts were measured on this binary.
- VP9: 10/11 clips. crowd_mot20_06 (1884x720) was not encodable at 40b21e1. f10ebac (any even size) landed later, so the next refresh will include the 11th clip. AV2: all 11 clips.
- Jetson ratios all predate today's default changes; none was measured at 40b21e1. h264: 124ab2a, before the zero-residual detector and QP cadence. HEVC Default: 4cc75ce, before coarse P-frame intra search (486898d) and chroma -3 (8ca06ee). HEVC Fast: bf9d72f, before the seed gate, SAO step, chroma changes and 486898d. AV1 Default: f3aba27, before the CDEF per-plane dispatch and the transform-split gate. AV1 Fast: 003c6fa, before the pre-transform skip and the NEW sub-pel skip. x264/x265 context ratios: 2de4680. VP9/AV2: not timed.

### Context: vs x264 / x265 (PSNR / VMAF BD, VAL-150, and our/their Jetson CPU time where measured; not the bars)

| Codec | Preset | x264-ultrafast | x264-veryfast | x265-ultrafast | x265-superfast |
|---|---|---|---|---|---|
| h264 | Default | -45.8% / -36.8%; Jetson 1.89x | -11.2% / -14.8%; Jetson 0.83x | +26.2% / +21.3% | +41.5% / +32.9% |
| hevc | Default | -60.5% / -52.9% | -36.5% / -38.4% | -21.1% / -17.8%; Jetson 0.28x | -7.9% / -7.0%; Jetson 0.20x |
| hevc | Fast | -60.5% / -53.6% | -34.9% / -38.3% | -15.6% / -13.0%; Jetson 0.26x | -6.2% / -7.2%; Jetson 0.19x |
| av1 | Default | -63.8% / -54.0% | -36.5% / -40.7% | -19.4% / -21.7% | -6.1% / -12.4% |
| av1 | Fast | -65.3% / -54.8% | -34.7% / -40.0% | -16.0% / -17.6% | -2.3% / -7.5% |
| vp9 | Default | -62.5% / -52.5% | -36.4% / -35.6% | -17.5% / -2.6% | -3.9% / -0.2% |
| av2 | Default | -51.6% / -42.5% | -25.4% / -15.5% | -2.1% / +15.4% | +10.5% / +28.9% |

| Anchor | P / key instr. (M) |
|---|---|
| openh264-baseline | 52.3 / 108.0 |
| svtav1-m12 | 60.9 / 340.6 |
| x264-ultrafast | 19.3 / 45.2 |
| x264-veryfast | 67.0 / 100.6 |
| x265-ultrafast | 258.8 / 755.7 |
| x265-superfast | 405.3 / 2650.1 |
<!-- scoreboard:end -->
