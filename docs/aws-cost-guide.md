# AWS cost guide (2026-11-24)

This guide says which machine each workload rents. Every tool default and every agent
follows it. The measurements were made once, on 2026-11-24, for $0.24 (ledger rows with
`Purpose=aws-cost`). Raw records and the scratch tools that made them are in
`~/nanocodec-data/aws-cost-records` (kept). The 20-minute loops are under
`runs/<type>/drift.jsonl`.

Before you launch, check:

```sh
python3 tools/dev/aws_choose.py WORKLOAD --hours H --boxes N
```

WORKLOAD is one of: `timing`, `ab`, `packed`, `packed-arm`, `build`, `build-arm`, `all`.
The tool is read-only. It prints today's spot price for each candidate in eu-north-1 and
in the spill regions, the free spot quota, and the estimate for N boxes for H hours. It
then names the pick.

## Rules (every agent, every tool)

1. **Check offerings and quotas before choosing.** Run `aws_choose.py`. Families differ by
   region: eu-north-1 has no c8a. Spot prices differ by up to 2x between zones of one
   region.
2. **Spot first, in eu-north-1.**
   - Spill regions cost 2.8-3.6x more. On 2026-11-24, c7i.24xlarge spot was $1.58/h in
     eu-central-1 and $2.00/h in eu-west-1, against $0.56/h in eu-north-1.
   - Waiting for home quota is usually cheaper than spilling. Spill only when a result is
     needed now, and say so.
3. **Use the smallest box that keeps the measurement valid** (table below). One encode at
   a time needs one quiet physical core, not a big box.
4. **Estimate the cost before launching, and report spend against the estimate** when the
   job ends. The ledger's `session cost` line is the spend.
5. **No on-demand without a stated reason** in the command's output or the commit. The
   only standing reasons are:
   - nc-remote's reclaim rule;
   - a type with no spot capacity in any region, when the job cannot wait.
6. **No idle boxes.**
   - Every box self-terminates: idle watchdog plus hard lifetime.
   - `aws_warm.py stop`, `nc-remote stop` and `aws_warm.py status` exist; use them when
     you finish.
   - Confirm `describe-instances` shows none of yours before you report done.
7. **Never a 48xlarge, metal or m-family box for packed work.** On 2026-11-24 they cost
   1.6-2.3x more per vCPU than c7i.24xlarge in eu-north-1:

   | Instance | $/h |
   |---|---|
   | c7i.48xlarge | 2.60 |
   | c7a.48xlarge | 2.25 |
   | m7i.24xlarge | 1.02 |
   | c7i.24xlarge | 0.56 |

8. **c7a (Zen 4) is not used (owner).** Its AVX-512 is double-pumped.

## Quotas and offerings (Service Quotas and describe-instance-type-offerings, 2026-11-24)

| Region | On-demand standard | Spot standard | c-families offered |
|---|---|---|---|
| eu-north-1 | 512 vCPU | **1200 vCPU** | c6i c7a c7g c7i c8g c8i (no c8a) |
| eu-west-1 | 512 | 512 | c6i c7a c7g c7i c8a c8g c8i |
| eu-central-1 | 512 | 512 | as eu-west-1 |
| us-east-1 | 512 | 512 | as eu-west-1 |

- **eu-north-1 sizes:** c8g from `.medium` (1 core); c8i from `.large` (one core plus its
  SMT sibling).
- **Spot is shared.** eu-north-1's spot quota is shared by every agent, the benchmark
  fleet and the build box. On 2026-11-24 at 08:08 it had 7-143 vCPU free.

## Per workload

| Workload | Recommended | Measured | Runner-up | Fall back when |
|---|---|---|---|---|
| 1. Benchmark absolute timing | **c8i.2xlarge spot, eu-north-1** (BP-3.10, unchanged) | 0.3-0.4 % per-encode sd; 0.1-0.4 % drift in 20 min; boxes within 1.3 %. $0.057-0.074/h = **$/encode-hour**. | c8g.2xlarge spot ($0.063-0.124/h), the second family | No spot capacity: wait. Never a .large (see below). |
| 1b. Candidate, Graviton timing | **c8g.medium spot** (recommendation to the owner; not a default) | 0.42 % / 0.70 % sd, drift +0.0 / +0.4 %, 1 box. $0.0057-0.0086/h (about $0.013/h with IPv4 and volume) | c8g.2xlarge | Needs a 2-3 box confirmation first (about $0.01) |
| 2. Paired CPU A/B (aws_cpu_ab) | **c8i.2xlarge + c8g.2xlarge spot, eu-north-1** (current default) | as row 1 | c8g.medium for the Arm side (same notes as 1b) | zen5 (c8a.2xlarge, on demand, eu-west-1, $0.46/h): only when x86 AMD is the question |
| 3. Metric scoring (CPU libvmaf), packed | **c7i.24xlarge or c6i.24xlarge spot, eu-north-1**, whichever is cheaper per vCPU at launch | c7i: 7,294 points/h, **13.0k points/$** at $0.562/h. c6i: 6,149 points/h, **11.7k/$** at $0.526/h (14.1k/$ at its $0.437 best-zone price) | c8i.4xlarge: 1,787/h, 10.5k/$ | Quota: wait. Spill only if needed now (rule 2). |
| 4. Untimed packed encodes | same pair as row 3 | Our AV1 medium, 720p, 150 frames. c7i: 92,790 encodes/h, **165k/$**. c6i: 94,245/h, 179k/$ (216k/$ at best-zone price) | **c8g.8xlarge (Graviton4): 71,068/h at $0.164/h = 434k/$, 2.6x cheaper**. Needs aarch64 builds and tools, see "Not yet possible" | Same as row 3 |
| 5. Builds and tests (nc-remote) | c7i/c6i .24xlarge spot (current), **recommend 48 vCPU, below** | Cold `cargo build --release -p nanocodec-cli`: c7i.24xlarge 369 s ($0.058); c8i.4xlarge 359 s ($0.017); c8g.8xlarge 243 s ($0.011, aarch64) | c8g.8xlarge for aarch64 work | Reclaim rule (nc-remote) |
| 6. History, retime, other occasional runs | Packed: as row 3. Timed: as row 1. | - | - | - |

**$/encode-hour** is the box's hourly price, because a timing box runs one encode at a time.
Add $0.005/h of public IPv4 and about $0.002/h of root volume to each box. On a c8g.medium
these are about as much as the instance itself.

### 1. Timing: small sizes measured (20-min loop: x264 medium and our AV1 medium, 720p, 150 frames, alternating)

The harness waited in `wait4` during each encode. It ran no sampler and no perf, and took
CPU time from rusage. The timed vCPU was 1, or 0 on the 1-vCPU c8g.medium. There was one
box per size.

The c8i.2xlarge and c8g.2xlarge rows are the BP-3.10 records (`runs-stock2-*`, first 20
minutes, two boxes each). Their harness also ran perf and a 100 ms frequency sampler.

| Box | Spot $/h | x264 CPU s | sd | drift | AV1 CPU s | sd | drift | vs 2xlarge mean (x264, AV1) |
|---|---|---|---|---|---|---|---|---|
| c8g.medium | 0.0057 | 3.074 | 0.42 % | +0.01 % | 1.549 | 0.70 % | +0.36 % | +0.8 %, +2.1 % |
| c8g.large | 0.0181 | 2.998 | 1.30 % | +0.10 % | 1.487 | 1.81 % | -0.06 % | -1.6 %, -2.0 % |
| c8g.2xlarge a/b | 0.063-0.124 | 3.047/3.050 | 0.40/0.45 % | +0.2/-0.3 % | 1.516/1.519 | 1.15 % | +0.8/-0.9 % | reference |
| c8i.large | 0.0142 | 2.243 | **5.25 %** | -1.34 % | 1.305 | **3.25 %** | -0.63 % | +5.5 %, +2.7 % |
| c8i.xlarge | 0.0289 | 2.154 | 1.30 % | **-2.70 %** | 1.272 | 0.56 % | -1.05 % | +1.3 %, +0.1 % |
| c8i.2xlarge a/b | 0.057-0.074 | 2.139/2.113 | 0.42/0.37 % | -0.4/+0.4 % | 1.279/1.262 | 0.32/0.29 % | -0.1/+0.2 % | reference |

*Drift* is the last third's mean over the first third's.

**Findings:**
- **c8i.large is not valid for timing.** The harness and system share the timed core's SMT
  sibling, which gives a 3-5 % sd and windows up to 7.9 % apart. This agrees with c6a.large
  (+7.6 %) and c7i.large (3.2 % round sd).
- **c8i.xlarge is noisier than c8i.2xlarge:** 2.7 % x264 drift and 1.3 % sd. It saves
  about $0.03/h.
- **c8g.medium was as quiet as c8g.2xlarge** at about 1/10 of the instance price. The
  harness shares the only vCPU but only waits; wall/CPU was 1.008.
  - Its mean was +0.8 % (x264) and +2.1 % (AV1) over the 2xlarge pair. That is within the
    spread one box can show, but one box cannot separate box bias from size.
  - So a switch needs 2-3 more boxes (about $0.01). It is a benchmark-machine change, so
    it goes to the owner.
- **c8g.large was noisier than c8g.medium** on this one box: 1.3-1.8 % sd.

### 3-4. Packed throughput

Every vCPU ran one worker. The encode batch was 20 encodes per worker. The scoring batch
was 2 scores per worker: libvmaf 3.2.1 with VMAF v1 + float_ms_ssim + psnr, `--threads 1`,
720p, 150 frames.

| Box | vCPU (cores) | Spot $/h paid | Encodes/h | Encodes/$ | Points/h | Points/$ |
|---|---|---|---|---|---|---|
| c7i.24xlarge (Sapphire Rapids) | 96 (48) | 0.5618 | 92,790 | 165k | 7,294 | 13.0k |
| c6i.24xlarge (Ice Lake) | 96 (48) | 0.5261 (best zone 0.4368) | 94,245 | 179k (216k) | 6,149 | 11.7k (14.1k) |
| c8i.4xlarge (Granite Rapids) | 16 (8) | 0.1699 | 26,559 | 156k | 1,787 | 10.5k |
| c8g.8xlarge (Graviton4) | 32 (32) | 0.1639 | 71,068 | **434k** | - (no arm libvmaf) | - |
| c7a.24xlarge (2026-11-23, excluded) | 96 (96) | 0.6148 | - | - | 9,590 | 15.6k |

- **Encodes:**
  - Graviton4 gives about 2.6x the packed encodes per dollar of any x86 box. Each vCPU is
    a physical core, and its spot price per vCPU was the lowest (c8g.8xlarge $5.12 per
    1000 vCPU-h).
  - c8g.16xlarge was $0.35/h ($5.47 per 1000 vCPU-h); no larger c8g was cheaper per vCPU.
- **Scoring:** c7i and c6i are within ±10 % per dollar, depending on the zone price. Take
  whichever is cheaper per vCPU at launch: `aws_warm` already picks the cheapest per vCPU.
- **Spot reclaim:** the c8i.4xlarge was reclaimed 11 minutes in, after its build.

### 5. Build box

| | c7i.24xlarge | c8i.4xlarge | c8g.8xlarge (aarch64) |
|---|---|---|---|
| Cold `cargo build --release -p nanocodec-cli` (fat LTO), `-j nproc` | 369 s | 359 s | 243 s |
| $ per cold release build | $0.058 | $0.017 | $0.011 |
| Gate-profile `cargo test --workspace --lib --bins` | 110 s | (reclaimed) | 63 s |

- **Test timing caveat:** the test runs stopped at `help::tests::cli_reference_is_current`,
  which needs `docs/` (not uploaded). So the test times are mostly compile time.
- **A release build does not use 96 vCPUs.** The fat-LTO link is serial, so a 16-vCPU box
  builds as fast. The 96-vCPU box earns its size only from concurrent jobs.
- **Utilisation** (CloudWatch CPUUtilization, every build box in eu-north-1, last 3 days,
  61 box-hours, 5-minute averages):

  | Statistic | CPU |
  |---|---|
  | mean | 15.2 % |
  | median | 7.7 % |
  | p75 | 15.6 % |
  | p90 | 35.7 % |
  | p95 | 82.7 % |

  - 33.5 % of the time was under 5 %, and 92.7 % was at or under 50 % (48 vCPU).
  - On one `nc-remote status` sample (08:17 UTC) all 12 slots were free.
  - The box runs 17-26 h a day for about $10-22/day. In total: c6i $77.5, c7i $38.5 and
    c7a $33.1 under `buildbox`, plus the overflow pool.
- **The idle watchdog (10 min, overflow 20 min) is short enough.** The box is rarely idle
  for 10 minutes: it is mostly up but nearly empty. The cost is the size, not the idle
  tail.
- **Recommendation (coordinator decision; not changed here):** a 48-vCPU box (c6i.12xlarge
  $0.218/h or c7i.12xlarge $0.43/h spot today) with the existing overflow box for the p95
  bursts.
  - This is half the price or less.
  - Caveat: CloudWatch measures CPU, not slot occupancy. The 2026-11-21 change to 96 vCPU
    was made for slot queueing (verify, identity, callgrind). Log slot occupancy for a day
    first.
  - Separately, aarch64 builds for aws_cpu_ab are 5 min cold, cross-compiled on the x86
    box. A native c8g.8xlarge builds in 4 min for $0.011.

## What the tools do by default now

- **Packed x86 boxes** use the c7i/c6i pair; no c7a, m-family, 48xlarge or metal:
  - `aws_session.THROUGHPUT_X86_TYPES` = c7i.24xlarge, c6i.24xlarge.
  - `aws_measure.AUTO_SIZES` = c7i/c6i at 8/12/16/24xlarge.
  - `aws_warm.WARM_TYPES` = c7i/c6i at 24/16/12xlarge, cheapest per vCPU first.
  - `aws_heldout_chart` and `heldout_fleet` default to c7i.24xlarge (pipe-cleaner
    c7i.4xlarge).
- **`tools/dev/aws_choose.py`** is the check for rule 1.
- **Unchanged:**
  - `tools/bench/fleet.py`: c8i.2xlarge, BP-3.10.
  - `aws_cpu_ab`: c8i.2xlarge + c8g.2xlarge spot, eu-north-1.
  - `nc_remote` sizes: see the build box recommendation.

## Recommendations for the owner (not applied)

1. **Graviton timing on c8g.medium** (benchmark second family and aws_cpu_ab graviton4).
   - It is about 1/10 of c8g.2xlarge's instance price and measured as quiet.
   - First run 2-3 more boxes (about $0.01) to check box-to-box spread.
   - cpu_ab_box would need `timed_cpu=0` on a 1-vCPU box.
2. **Build box at 48 vCPU** with overflow, after a day of slot-occupancy logging.
3. **Packed encodes on Graviton4** (c8g.8xlarge, 2.6x cheaper per encode).
   - This needs aarch64 builds of ffmpeg/ffprobe and libvmaf for aws_measure / aws_warm.
   - Our encoder's streams are ISA-independent (checkasm bit-exactness), so quality
     results would not change.
   - Until then, x86 packed boxes stay the default.

## Not yet possible / not measured

- **aarch64 tools:** no aarch64 libvmaf or ffmpeg is staged, so scoring on Graviton is
  unmeasured.
- **Between-box spread** for c8g.medium, c8g.large, c8i.large and c8i.xlarge: one box
  each, by the owner's budget.
- **Whole test suite:** time on any box (see the test caveat).
