# Stored camera video at 5 pictures a second (2026-12-26)

What our encoder does for recordings, as against live streaming: 24 clips (12 fixed cameras, 5 crowds,
7 body-worn, a seeded draw, `tools/bench/stored/clips.json`), 40 s each at 5 pictures a second, a key every
4 s unless stated. Four quantizers a curve; BD-rate on PSNR-YUV only (not J, not VMAF). CPU times come
from a shared, fully loaded box and are rough. Tools: `tools/bench/stored/run.py`, `report.py`.
How to use it: [the guide](../stored-video.md).
Builds: f0d0b9c0a, and this change for the held quality.

## Codecs and presets, fixed quantizer, against H.264 `veryfast`

| | Bits | CPU |
|---|---|---|
| H.264 `medium` | -13.4 % | 1.8x |
| HEVC `medium` | -22.3 % | 3.9x |
| VP9 `medium` | -20.3 % | 3.1x |
| AV1 `veryfast` | -4.9 % | 1.4x |
| AV1 `faster` | -11.8 % | 1.6x |
| AV1 `medium` | -26.7 % | 3.3x |
| AV1 `slow` | -28.9 % | 4.8x |

## Key spacing, against 4 s

| | 1 s | 2 s | 16 s | 16 s, fixed cameras |
|---|---|---|---|---|
| H.264 `veryfast` | +65 % | +24 % | -17 % | -30 % |
| AV1 `faster` | +78 % | +28 % | -22 % | -35 % |

## Rare keys with anchors (2026-12-27)

`ltr.anchor_interval`: an anchor reads the last key alone, and nothing after it reads anything between the two. So one
picture costs the key, its anchor and the pictures from there. `run.py --anchors`, fixed quantizer, against a key every 4 s;
"decoded" is the pictures decoded to show one at a random moment, mean and most.

| Key, anchor | Decoded | H.264 `veryfast` | AV1 `faster` | AV1 `medium` | AV1 `faster`: fixed, crowd, body-worn |
|---|---|---|---|---|---|
| 4 s, none | 10.5, 20 | 0 | 0 | 0 | 0, 0, 0 |
| 16 s, none | 40.5, 80 | -17.2 % | -22.1 % | -18.7 % | -35.2, -16.8, -3.5 % |
| 16 s, 1 s | 3.9, 6 | -6.9 % | -14.5 % | -11.9 % | -27.3, -14.7, +7.5 % |
| 16 s, 2 s | 6.4, 11 | -7.3 % | -17.0 % | -13.2 % | -28.6, -14.5, +1.2 % |
| 32 s, 1 s | 4.0, 6 | -4.1 % | -14.6 % | -11.2 % | -27.2, -14.4, +7.0 % |

- AV1 `faster`, 16 s and 1 s: every fixed-camera and crowd clip is smaller (-0.3 to -65 %), five of the seven body-worn ones
  larger (worst +18.6 %). An anchor took 0 to 22 % of a key's bits on fixed cameras and crowds, 25 to 51 % on body-worn ones.
- An anchor restarts the QP cadence, so it is always one of its finer pictures. Tried at 16 s and 1 s (AV1 `faster`, H.264
  `veryfast`): a boost of 2 or 9 QP in place of 5.6: -14.5, -14.1 % and -7.6, -4.9 %; no cadence -14.1 and -6.6 %; every
  picture reading the key too (`refs.second` 1) -15.9 and -7.1 % for 16 and 13 % more CPU. The defaults stay.

In the rate modes, 16 s keys against 4 s keys in the same mode (all; fixed, crowd, body-worn):

| | No anchors | Anchor every 1 s |
|---|---|---|
| Held quality, H.264 `veryfast` | -17.5 % | -8.6 % (-16.9, -7.3, +4.8 %) |
| Held quality, AV1 `faster` | -19.7 % | -10.1 % (-22.8, -9.2, +11.1 %) |
| CBR, 30 s buffer, H.264 `veryfast` | -16.4 % | +8.4 % (+18.5, -5.3, +1.0 %) |
| CBR, 30 s buffer, AV1 `faster` | -15.6 % | +7.3 % (+11.7, -5.0, +8.6 %) |

So anchors go with `--quality`, not with `--bitrate`: CBR spends what a still scene leaves over on making the pictures finer
than their key, and the next anchor, which reads the key, starts that again (seen in the rate log of one fixed camera: key at
index 180, a 56 kB picture at 151, the next anchor 77 kB at 141). Its budget does not know that the key is read by every anchor.

## Anchors that spread out (2026-12-28)

Since then `ltr.anchor_interval` is the fewest pictures between anchors and `ltr.anchor_max_interval` the most (0: four times
the fewest; equal: a fixed spacing). From the fewest on, each picture is measured before its place is decided
(`anchor_schedule.rs`): against the picture before it, against the key, and alone. It becomes an anchor once that is worth its
extra bits, a key where the scene is new and settled, else an ordinary picture. Same clips and comparison as above; decoded
counts only inputs that were coded.

| Key, anchor | Decoded | H.264 `veryfast` | AV1 `faster` | AV1 `medium` | AV1 `faster`: fixed, crowd, body-worn |
|---|---|---|---|---|---|
| 4 s, none | 10.4, 20 | 0 | 0 | 0 | 0, 0, 0 |
| 16 s, 1 s | 3.9, 6 | -9.4 % | -15.0 % | -12.5 % | -26.5, -14.9, +4.7 % |
| 16 s, 2 s | 6.3, 11 | -8.4 % | -17.9 % | -14.0 % | -29.6, -14.5, -0.2 % |
| 16 s, 4 s | 11.1, 21 | -14.0 % | -21.8 % | -18.3 % | -34.0, -19.1, -2.7 % |
| 16 s, 1 to 2 s | 4.3, 11 | -9.2 % | -15.8 % | -12.7 % | -26.4, -15.1, +1.9 % |
| 16 s, 1 to 4 s | 5.8, 21 | -11.7 % | -19.0 % | -15.8 % | -30.7, -15.9, -1.1 % |
| 32 s, 1 to 4 s | 6.2, 21 | -12.3 % | -20.8 % | -17.1 % | -33.3, -18.1, -1.3 % |

Rate modes, 16 s keys with anchors 1 to 4 s apart against 4 s keys in the same mode: held quality -13.2 % (H.264) and -15.2 %
(AV1 `faster`; body-worn +1.9); CBR, 30 s buffer, -1.1 and -2.1 % (fixed cameras +3.3 and 0.0; worst clips +14 and +8 %).

New keys, AV1 `faster`, 1 to 4 s; "joined" is 17 pairs of these clips with a cut 8 s after the first key, or 0.4 s after it:

| | 24 clips | Joined, 8 s | Joined, 0.4 s |
|---|---|---|---|
| Never before time | -18.7 % | +1.2 % | not run |
| Once age has cost the anchors a whole key | -18.1 % | -7.1 % | +20.2 % |
| Also at once for a new scene, a key priced as a picture without reference | -16.3 % | -9.8 % | -16.9 % |
| The same, priced 1.5 times that (kept) | -19.0 % | -11.8 % | -16.8 % |

Prices 1.25 and 1.7 gave -17.9 and -18.6 % on the 24 clips. Spacing by the bytes of the last anchor in place of measuring the
picture gave -17.3 % at 5.4 pictures (its count includes inputs not coded) and -10.6 % at 7.0 for H.264. The price, like the
rest here, was chosen on the clips it is reported on.

## One frame of delay

No gain at this rate. Fixed quantizer: +1.0 to +6.0 % by preset (body-worn +6.5 to +22.7 %). CBR with a 30 s
buffer: H.264 `veryfast` +0.2 %, AV1 `faster` -1.3 %, AV1 `medium` -1.6 %, for 7 to 12 % more CPU.

## Rate modes, against a fixed quantizer

| | H.264 `veryfast` | AV1 `faster` |
|---|---|---|
| CBR, 1 s buffer | +20.2 % | +18.0 % |
| CBR, 30 s buffer | +11.5 % | +9.0 % |
| Stopgap: CBR with `--min-qp`, loose | +5.4 % | +3.1 % |

## Held quality (`--quality`)

| | Ceiling 3x the mean rate | worst clip | Ceiling 0.7x the busiest 10 s |
|---|---|---|---|
| H.264 `veryfast` | -0.7 % | +2.4 % | +6.8 % |
| HEVC `medium` | +0.7 % | +3.1 % | +8.6 % |
| AV1 `faster` | -3.4 % | +2.0 % | +1.0 % |
| AV1 `medium` | -0.1 % | +2.8 % | +5.8 % |

- No 10 s window passed its ceiling in the 768 encodes at 5 pictures a second or the 768 at 10. Under the tight
  ceiling the busiest window used 84 to 85 % of it on average.
- At 5 pictures a second against 10 (same quality, a key every 4 s): 0.75 to 0.78 of the bits, PSNR within
  0.12 dB. Not half: keys, most of a fixed camera's bits, do not halve.
- At 10 pictures a second, roomy ceiling: -1.6 to +2.1 %, worst clip +7.4 %.

What it took, HEVC `medium` as example: the inter level floored at the quality with keys 6 QP finer +6.9 %;
without the learned structure choice, which deepens the quality cycle on still scenes to spend a budget, 0.0 %. Keys 8 QP
finer are best or level; 12 and 16 cost 2 to 11 % more. The key's still-scene boost made no difference and is not used.

The clips that set these choices are the ones measured, and are ours only; VC-1K and AOM-CTC were not run.

## Memory of one encoder, 1280x720

Most of what the command line shows is not the encoder: of 79-82 MB resident in an encode of 40 pictures
(cfb780e81), 65-67 MB were the memory-mapped input file and the program itself. The encoder's own memory
(`tools/dev/heap_census.py`, valgrind dhat, 8 pictures, CBR, no frame of delay):

| | Peak, whole process | References and their small copies | Used only while a picture is coded, largest buffers |
|---|---|---|---|
| H.264 `veryfast` | 13.1 MB | 10.2 MB | 0.6 MB |
| HEVC `medium` | 20.1 MB | 7.8 MB | 8.4 MB |
| AV1 `faster` | 18.7 MB | 10.2 MB | 4.7 MB |
| AV1 `medium` | 16.3 MB | 7.8 MB | 5.0 MB |

The process figure includes the command line's 1 MB output buffer. HEVC's share is the coefficients and
block choices of a whole key frame, held until it is written.

A pool shared by encoders on one thread could save the last column at most, for every encoder but one, and
never the references. Not built: it needs a new interface through every codec, and for H.264 saves nothing
to speak of. Worth another look if hundreds of HEVC or AV1 streams have to fit in one machine.

## Where fixed anchors cost bits (2026-12-28)

A user report: at a held quality, anchors at a fixed one-second spacing made four crowd clips and two
body-worn ones larger than a key every 4 s. Reproduced on nine of its clips (diagnosis only, nothing is tuned
on them): AV1 Faster, 5 pictures/s, `--quality` 90 to 140 under 4 Mbit/s, no holds, the first 60 s at most,
luma-PSNR BD-rate against a key every 4 s. "Decoded": pictures decoded for one still, mean and most.

| Layout (key at most every 32 s) | Crowds (4) | Body-worn (2) | Quiet cameras (3) | Decoded |
|---|---|---|---|---|
| No anchors | -6.0 to -2.9 % | -4.5, +1.6 % | -67 to -62 % | 73.5 (160) |
| Anchor every 4 s | -2.9 to +0.6 % | -0.1, +1.8 % | -54 to -47 % | 11.3 (21) |
| Anchors 1 to 4 s | -1.4 to +2.7 % | +2.2, +8.1 % | -62 to -46 % | 6.4 (21) |
| Anchor every 1 s | +4.0 to +10.8 % | +11.0, +11.1 % | -62 to -48 % | 3.9 (6) |
| Anchor every 4 s, two temporal layers | +6.6 to +16.0 % | +11.0, +16.4 % | -56 to -54 % | 6.8 (12) |

- **Cause:** on the busy clips an ordinary picture already costs 16 to 28 % of a key, so rare keys save little,
  and an anchor costs 30 to 60 % of one.
- **Two levels of anchor** (small ones reading the last large one) were first dismissed here on an estimate of
  size alone. That was wrong: measured, they are worth having (next section).
- **Quiet cameras:** at `--quality 120` an unchanged picture costs 230 to 360 bytes; keys are 58 to 81 % of the
  bytes, and dropping four ordinary pictures in five would save 7 to 13 %. A key gap above 32 s did not help on
  two five-minute recordings (-2 % and +5 % bytes): the schedule renews the key sooner, and
  `MAX_REFERENCE_AGE` ends it at 256 pictures in any case.

## Two levels of anchor (2026-12-29)

`ltr.anchor_levels` 2: an anchor from the key every `ltr.anchor_max_interval` pictures, and between them small
anchors from the last anchor every `ltr.anchor_interval`. The same 24 clips, fixed quantizer, PSNR BD-rate against a
key every 4 s; "Decoded" is mean and most pictures for one still.

| Key at most every, anchors | Decoded | AV1 `faster` | AV1 `medium` | H.264 `veryfast` |
|---|---|---|---|---|
| 16 s, every 1 s | 3.9 (6) | -15.0 % | -12.5 % | -9.4 % |
| 16 s, 1 to 4 s | 5.8 (21) | -19.0 % | -15.8 % | -11.7 % |
| 16 s, every 4 s + small every 1 s | 4.4 (7) | -18.0 % | -13.9 % | -10.6 % |
| 32 s, 1 to 4 s | 6.2 (21) | -20.8 % | -17.1 % | -12.3 % |
| 32 s, every 4 s + small every 1 s | 4.5 (7) | -19.8 % | -15.1 % | -10.5 % |
| 32 s, every 8 s + small every 1 s | 4.5 (7) | -19.0 % | -14.0 % | -9.0 % |

- **Against an anchor every 1 s** (16 s keys, nearly the same decoding): 3.3 % smaller in AV1 `faster` (21 of 24 clips),
  1.3 % in AV1 `medium` (13), 1.4 % in H.264 (15). One clip, `pool_otw_homes_00168`, is 15 to 17 % larger in
  AV1; why was not established.
- **Against 1 to 4 s:** 1 to 2 % larger on average, for a third of the decoding at worst. Body-worn clips pay 3 to
  5 % more.
- **Placing anchors by cost, tried first:** an anchor in place of a small one wherever the source pictures said the
  difference paid off. Worse with a 4 s spacing (AV1 `faster`, 32 s keys: -16.5 %) and level with an 8 s one
  (-19.4 %). The fixed rule is simpler and keeps the better 4 s result.
- **CPU:** measured on a shared box with other work running, so no figure is given.
