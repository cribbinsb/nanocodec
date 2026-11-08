# Realtime bitrate control

## Rate-control agent, 2026-11-08: protocol, diagnosis, candidates

### Measurement protocol (`eval/nceval/cbr.py`)

`python3 -m nceval.cbr run --binary BIN [--label L --baseline-binary BASE]`
(from `eval/`, inside `systemd-run --user --scope -p MemoryMax=8G
-p MemorySwapMax=0 nice -n 10`, ≤ 4 workers). Each clip is coded at targets
200/350/600/1000/1500 kbps (720p30, scaled by pixel rate^0.75, capped at 50%
of the source rate), 150 frames, GOP 300, 1000 ms buffer. The achieved rate
is the x axis; sequence PSNR-YUV, VMAF v1, worst-1% frame PSNR-YUV and
worst-1% VMAF are the y axes for BD-rate. It reports BD-rate against our own
fixed-QP curve (four QPs spanning the CBR curve) and against SVT-AV1 M12
`--rtc` CBR (AV1) and openh264 bitrate mode (H.264). Per point it also
reports the rate error, strict-CBR leaky-bucket overruns (drain = target),
the worst 1-s window and the flicker (mean |ΔPSNR-Y|, |ΔVMAF| frame to frame).
Points more than 10% over target are "unreachable" (the encoder ran out of
QP range) and are excluded from BD.
Every stream passes the two-standard-decoder gate plus our own
reconstruction. Point JSONs are cached by binary hash and settings under
`work/ratecontrol/cbr/`; VMAF display copies go on disk (never /dev/shm) and
are deleted per run. With `--baseline-binary`, a candidate is coded in CBR
only and judged against the baseline build's cached curves.

The openh264 anchor uses `tools/openh264-harness --bitrate` (built against
pinned v2.7.0 into `work/ratecontrol/bin/`). Gotcha: a zero `iMinQp`/`iMaxQp`
makes openh264 silently replace the range with 12..42 (`MAX_LOW_BR_QP`), which
capped its rate control. The harness uses 1..51. openh264 cannot go below
its QP-51 rate either (pan: 399 kbps at fixed QP 51).

Screening (`FASTBD`-style, not acceptance): own-recon PSNR-YUV BD of a
candidate's CBR curve against the base at the same four targets, 5 TRAIN clips
(crowd_mot17_09, pan_jaad_0117, static_meva_hospital, lowlight_city_night,
handheld_mot17_11), 150 frames.

### Diagnosis (base 679530a/972f14d controller)

- Overruns happen only at unreachable targets: at 200 kbps on crowd,
  handheld and pan, every H.264 P frame is already at QP 51 (rate +42% to
  +107%). Below the maximum QP there are no overruns, and the rate error is
  +1% to +8% (part of the excess is the GOP-300 key loan not repaid in 150
  frames). Frame dropping, like SVT's skip credits, is future work.
- Controller cost against our own CQP (PSNR BD, screen): mixed/motion clips
  −3% to +6%; lowlight +31% (H.264) / +112% (AV1). Cause: **key sizing**. The
  key's fixed budget (8× an inter frame) leaves it coarser than the following
  P frames on cheap static content (AV1 lowlight key qindex 224, P frames
  ~195), and every later frame inherits the poor key.
- Flicker: period-2 QP oscillation on static content (frame sizes alternate
  ~5×), because frame N's bits depend on frame N−1's reconstruction. Damping
  alone (`--max-qp-step 2`) lowers flicker 0.32 → 0.23 dB but costs +1.8%
  PSNR BD: the oscillation acts as an accidental base-frame cadence.

### Controller structure added

- `select(is_key, index, hint, LayerPosition)`: the hierarchical-P interface
  (`layer.rs`); flat only for now.
- One rate model per cadence role (base/middle/leaf) plus the key model. The
  inter *level* quantizer is solved so that the cycle-average predicted bits
  meet the budget; frame QPs are level + role offset (step-ratio units, all
  codecs). Smoothing (`max_step`) limits the level, not the offsets. Real
  temporal layers should map onto the same slots.
- Registered params (`rate.*`, all default off, which is byte-identical):
  `cadence_period/base_boost/leaf_penalty/static_scaling`,
  `first_key_boost_scale`, `key_level_offset`, `key_level_static_scaling`.
  Fixed QP applies the cadence offsets too; the key params act only under
  rate control.

### Screen results (PSNR-YUV BD vs base CBR; negative is better)

| Candidate | H.264 | HEVC | AV1 | Notes |
|---|---:|---:|---:|---|
| cadence 4/3/1, CQP (fixed QP) | −5.7% | −6.8% | −3.1% | flicker 0.1 → 0.6 dB |
| cadence 4/3/1, CBR | −3.8% | −8.4% | −6.0% | worst-1% worse on pan/handheld |
| cadence 4/3/1 static-scaled, CBR | −4.3% | −5.1% | – | worst-1% −2.5/−1.9%; motion ≈ 0 |
| key boost 8 → 20 (GOP 300) | −3.2% | – | −6.4% | motion clips +2–3% |
| key_level_offset 3, GOP 60 | −5.9% | −4.3% | −7.1% | motion ≈ 0 |
| key_level_offset 6, GOP 60 | −6.3% | – | −9.4% | pan/handheld +1.3% |
| max-qp-step 2 | +1.8% | – | – | flicker down |
| model scene reset off | +0.3% | – | – | neutral |

## Original controller — 2026-11-07

## Implementation

`nc-encoder::RateControlConfig::new(target_bps)` enables the shared controller
through `Encoder::set_rate_control`. Reconfiguration preserves references and
learned models. `disable_rate_control` restores the original fixed-QP policy;
`request_keyframe` refreshes the next frame without resetting controller history.

The controller reuses current-frame analysis, with separate key/inter bit models,
actual packet feedback and a GOP-amortized key budget. Inter-to-inter QP smoothing
avoids spending extra bits on the P frames surrounding a keyframe. Keyframes use
their own budget directly. Native H.264/HEVC QP and AV1 AC-step tables drive the
rate model. All three backends honor the actual frame quantizer under rate control;
fixed-QP-only keyframe boosts are suppressed while RC owns the key budget.

Signed long-term bitrate debt and physical peak-drained buffer occupancy are
separate. Unused average-rate credit cannot enlarge physical buffer headroom.
Configuration covers target/peak rates, buffer duration, QP limits, P-frame QP step,
key budget and model/bootstrap constants. Model-exponent changes invalidate models
whose units changed. Packet totals, buffer/peak overruns and maximum-QP saturation
are observable through `RateControlStats`.

There is no lookahead, filler, frame dropping or re-encoding. Peak/buffer limits
are best-effort prediction constraints; a scene change or saturated QP can exceed
them and is counted. This does not implement transport pacing, row-level correction,
AQ, cyclic refresh or strict HRD signalling. Simple content can undershoot target.

## Interfaces

Native CLI accepts `--bitrate` and `--peak-bitrate` in kbps, `--buffer-ms`,
`--min-qp`, `--max-qp`, `--max-qp-step`, and `--rate-log` CSV. Without `--bitrate`,
fixed-QP behavior is unchanged. `--qp` is optional as a startup seed in bitrate
mode. See `crates/nc-cli/README.md` for complete examples.

Browser panels default to target500/peak1000 kbps and a1000ms buffer. Changing
rate/mode/buffer preserves workers, references and saved packets, but clears the
rolling measurement history. Other encoding settings restart the pipelines.
A shared button requests next-frame keys. QP and buffer occupancy/overruns are
shown beside the measured packet bitrate. Fixed quantizer remains selectable.

## Validation and evidence

- Independent fixed-QP before/after regression: three codecs, default/fast,
  aligned/cropped input, key/P/repeated-key chains; identical packets and
  reconstruction. `overnight/cqp-rc-regression/result.json`.
- Controller tests cover target-sensitive startup, current-frame complexity,
  packet budgets and scene spikes, physical buffer bounds, live changes,
  separate key/inter smoothing and unattainable-target reporting.
- AV1 frame-header tests verify actual coded QPs100/140/80 for key/P/forced-key
  configurations and restoration of fixed-QP key scaling when RC is disabled.
- The browser180-frame test changes500→250 kbps halfway, with repeated keys and
  an extra requested key at125. Expected overall375 kbps; actual H.264371.73,
  HEVC371.26, AV1372.58. All540 decoded frames match both standard decoders
  exactly. Peak buffer fractions remain below0.484 in this1000ms test.
- Native90-frame body/crowd tests at200 kbps/500ms/peak400 produce195.0–196.6 kbps,
  with last-two-second rates196.2–200.7 and no buffer overruns on those two sources.
  The completed18-case screen adds lowlight, pan, static and scene changes:
  actual rates195.02–197.50 kbps. All1620 decoded frames match encoder
  reconstruction and both reference decoders. Two AV1 cases (static and the
  scene-change sequence beginning with that static source) each report one startup
  overrun:3,637.33 bits beyond the100,000-bit peak-drained buffer. This remains an explicit
  limitation, not a strict-buffer pass.
- Browser UI checks pass: equal default targets, live target change without
  restart, requested keys, fixed/bitrate-mode switching, shutdown and mobile layout.

Browser evidence: `/home/mark/nanocodec-data/work/browser-demo/rate-control-v2/`,
`rate-ui.log`, `rate-workspace-tests-v2.log`, `rate-lint.log`.
Native evidence: `/home/mark/nanocodec-data/work/overnight/cdef-agent/realtime-ratecontrol/`.
Keep native and browser preprocessing/measurement identities separate.

## Bugs caught during integration

Variable-QP natural streams exposed an existing HEVC subset-decoder TU identifier
collision: skipped regions defaulted toTU0, aliasing the first coded TU and
suppressing boundary filtering. Uncoded regions now use a non-colliding sentinel.
A deterministic64x64 two-frame fixture differs by69 pixels before the fix and
matches encoder reconstruction/FFmpeg/HM afterward. The original failing90/180-frame
streams also match exactly after the fix, without re-encoding them.

The first controller revision limited QP movement across key/P transitions. This
forced unnecessary fine-quantizer P frames around keys, then excessive recovery.
Smoothing only the P-frame sequence removes that pumping. Startup key complexity
was corrected from4 to8 using the native multi-codec evidence; buffer limits were
not relaxed. The old browser regression artifacts remain in `rate-control/`;
the validated revision is `rate-control-v2/`.

## Reboot recovery

The machine was rebooted at19:10 after a hard hang. Previous-boot kernel evidence
shows NVIDIA mapping allocation errors at19:07:38, GPU MMU timeouts and a GPU-locked
watchdog report at19:10:08. The initiating process is not established; browser
validation ran nearby in time. Saved workspace tests, UI checks and all18 native
round2 certificates survived. Automated browser scripts now disable GPU and GPU
compositing, but no browser tests were restarted during recovery. Only the local
static server was restarted at the user's request. Evidence:
`work/browser-demo/reboot-2026-11-07/`. Do not restart old handles/PIDs after reboot.

### Saved-packet buffer audit

`round2/physical-buffer-audit.json` independently replays every saved CSV packet
against the configured400kbps peak drain and100,000-bit capacity. All18 cases
match every reported occupancy and overrun counter. The two AV1 events are the
same first source frame, at qindex163, with a16,288-byte packet. Their physical
excess is3,637.33 bits (3.64% of capacity), not16,970.67 bits. The original
`maximum_interval_excess_bits` report used the200kbps average-target drain;
that is a separate average-rate envelope and must not be described as peak-buffer
overflow. No streams or metrics were recomputed for this audit.

## Planned keyframe allocation correction (2026-11-07)

Integrated5a9e445/2708858 correct the expected periodic-key burst being treated
as excess rate debt. A scheduled key allocation is amortized across the GOP;
extra forced keys receive no free allocation. Real signed target debt is retained
when buffers shrink, and physical peak/VBV occupancy remains separate. Eleven
unit tests include periodic/forced keys, live target changes, period1, mid-GOP
enable, and a900frame buffer1ms/keyboost64 stress case.

R3 validation: all18cases pass standard+own/recon gates; actual198.01–200.47kbps
at200target. AV1five natural V1 mean+.542points, including lowlight-.403; actual
bitrate is closer to target than R2, so this is not an equal-rate RD claim.
Post-key P Y-PSNR mean gains across6contents H264+1.349/HEVC+1.102/AV1+.972dB.
The two AV1 startup3637bit physical overflow events are unchanged from R2.

Integrated source2708858 live test (includes HEVCscale2):180frames,500→250kbps
at90,peak2x/buffer1s,forcedkey125. Overall H264/HEVC/AV1 rates374.004/373.896/
375.037kbps vs375expected; all540frames standard+own/recon exact. Parsed keys
[0,30,60,90,120,125,150]; zero physical/peak overflows. Source is the native90frame
bodycam prefix looped twice, not the original browser test's input identity.
Evidence `work/overnight/cdef-agent/realtime-ratecontrol/round3-planned-key/`
and `dynamic-r3/`. No GPU/browser automation used for these checks.
