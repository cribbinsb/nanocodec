# Realtime bitrate control — 2026-11-07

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
