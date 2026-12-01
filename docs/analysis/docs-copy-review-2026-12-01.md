# Docs and copy review (Gemini, 2026-12-01): triage

Gemini's editorial and factual review of the README, the usage docs and the results pages, each claim
checked against the code, the data files and the provenance records. "Fixed" items landed on `main`
(ecf1ad4d7). The proposals were approved by the owner on 2026-12-01 and landed after the results-site
consolidation (one site in web/results, one generator, tools/bench/preview.py): the README opening and
conformance table, the demo notice, the computed headline strip, install-first Getting started, the
README's figures generated from the site data (tools/bench/readme_chart.py --readme, checked by
eval/tests/test_readme_figures.py) and the research CLI flags moved to `nanocodec help --developer`.

## What the review missed: which results site is live

`tools/web/publish.sh` excludes `/results/` from every demo publish. The live results site
(cribbinsb.github.io/nanocodec/results/) is the benchmark site, `tools/bench/pages/` rendering the BP-4
reports (`tools/bench/preview.py`, the "Site:" commits on gh-pages). `web/results/` on `main` is the
older generator's site (`nceval.site`), which is no longer published. Most of the review's results-page
findings (section 1 items 2, 4, 5 and 7, section 2 item 2) are about `web/results/`, so readers never saw
them. They were cheap to fix and the page tests cover them, so they are fixed anyway. The live pages were
then checked for the same kinds of error, with these results:

- The zero line is the same on every live page (x264 medium `--tune psnr`; `--tune ssim` for
  MS-SSIM), so the review's zero-line switch (section 2.2) does not affect the live site.
- The live compliance and method pages said "compliant by re-coding". That overstated
  `--strict-buffer`, which bounds the buffer only at the target rate (fixed: see 2.3).
- The live method page said the History page was "withdrawn". It is published with its tracking check
  passing (fixed).
- The live decoders page gave stale conformance counts (fixed: see 1.3).

## Triage

| # | Claim | Verdict | Evidence | Action |
|---|---|---|---|---|
| 1.1 | rust-api.html says the crates are not on crates.io | True | crates.io API: `nanocodec`, `nanocodec-cli`, `-h264`, `-encoder`, `-rtp`, `-common` all at 0.10.0 | Fixed: the page now leads with `cargo add nanocodec` (features per codec), `nanocodec::rtp`, and the separately published `nanocodec-*` crates. No version is typed into the page |
| 1.2a | method.html: AQ prose vs `--aq-mode=3` in the rendered commands | True, but the **prose was right** | The published charts' libvpx and libaom rows last changed on 2026-11-21. Cyclic AQ entered the harness on 2026-11-23 (2b8b831d6, "until now they coded with AQ off"). The pages rendered the current harness's command | Fixed at the source: `nceval.site.CHART_REFS_WITHOUT_CYCLIC_AQ` drops `--aq-mode=3` from those commands until the charts are re-measured (chart.json and buffer.json) |
| 1.2b | method.html: speed timed at fixed QP vs "Timed in the same CBR mode" | True, but the **prose was right** | All four published timing records (`bd-vs-speed-timing*.json`) are fixed-QP (3 clips, 600 kbps rung). The CBR commands came from `bd-vs-speed-plan.json`, the *next* timing's plan | Fixed at the source: `site.py` emits plan commands only when the plan's mode is the published records' mode. The method and speed pages now write their timing sentence from `chart.timed_on` (`common.js timedOn`) |
| 1.2c | method.js Builds table shows 8b492382 / 730e4e16 | True | `base_build` codes none of the plotted presets (33 at 4fc9a1de, 1 at c9cff89f, 1 at 20d31869) | Fixed: the column shows `measured.builds` (the plotted presets' builds) |
| 1.2d | method.html: window comparison "the same build" | True | window.json: release 0.4.0 (c9cff89f), against the charts' 0.5.0-era build | Fixed: "one build was measured both ways ... an earlier build than the charts' (named under the table)" |
| 1.3 | Stale decoder conformance counts (cli.html, README) | True, and **wider than reported** | FAQ#conformance: H.264 190/190, VVC 272/283, VP9 314/314, AV1 Argon 3343/3343, AV2 117/128. The same stale figures were also in 5 crate descriptions and READMEs (shown on crates.io), the `nanocodec` crate doc, the nc-cli README, ARCHITECTURE.md, PROCEDURES.md and the **live** decoders page (`tools/bench/pages/decoders.js`: H.264 110/190, VVC 226, VP9 305, AV2 30) | Fixed. The FAQ is the one source: cli.html, the live decoders page, the crate docs and ARCHITECTURE now state scope without counts and link to it. The README keeps its summary, corrected (AV1 Argon added, AV2 117/128) |
| 1.4 | yardsticks.html stale (VP9, VVC, AV2, wasm, machines) | True (unpublished page) | decoders.json: libvpx, VVdeC, AVM + dav2d timed in process; three AWS timing machines | Fixed |
| 1.5a | results/index: "all three clip sets ... 2026-11-15 at bad14976" | True (unpublished page) | bad14976 is in no view; there are four CBR sets | Fixed: the sentence now defers to each chart's caption, which is generated |
| 1.5b | "development clips flatter most of our presets" | Partly | fresh held-out better than dev for 19 of 35 presets; all-held-out worse for 29 of 35; VC-1K better for 21 of 35 | Fixed: no direction is claimed ("not a fair test of our presets"; "which set gives the better number varies by codec") |
| 1.6 | VP9 spatial SVC over RTP: README vs link-panel.js / web README | README right | rtp.md: carried since 2026-11-27 (3e951f329). The link panel's reason was written 8 minutes earlier (fd7f51e0b) | Fixed the tooltip and web/README (the demo does not send it yet; nanocodec-rtp does). Proposed: enable it in the demo (needs a page test) |
| 1.7a | svc.html: Jetson applies the PC's ratios | True (unpublished page) | svc.json: the Jetson was timed in pairs; only `*` points in svc-chart.md are estimates | Fixed |
| 1.7b | speed.html: our decode timing includes construction and framing, vs decoders.json "decode loop only" | **Page right**, record inexact | `nc-cli decode.rs --bench`: each pass builds a fresh decoder and walks the container framing in memory | Fixed provenance.json (4 records) and so decoders.json |
| 1.7c | buffer page "from its next release / 0.6.1" | True | 0.6.1 was never tagged. `recode_overflow` 1.15 and `--strict-buffer` first shipped in v0.7.0 | Fixed in `buffer_note.POSITION` (0.7.0) and the cost record's arm label |
| 1.7d | docs/index.html: SIMD128 "(required)", no SVE2, no containers | True | `pkg/scalar/`; nc-dsp `Isa::Sve2`; `--output .mp4/.mkv/.webm` (not AV2) | Fixed |
| 1.7e | presets.html: only HEVC has veryslow; bad14976 CPU multipliers | True | cli.json: VVC has veryslow | Fixed: the stale multipliers now link to results by codec |
| 1.7f | web/README: analytics, 2 modules, BUILD_JOBS 2, preset list | True | GoatCounter; 3 modules; `${BUILD_JOBS:-3}`; codecs.js presets | Fixed |
| 1.7g | Broken widgets: empty speed chart card, XPSNR tab, dead J ≤600k / 600k–4M buttons, Slower/Veryslow order, orphan ‡, history empty caption | True (unpublished pages) | 0/159 lens rows have XPSNR; no view has j_low/j_upper; PRESET_ORDER lacked Slower/Veryslow | Fixed: a metric is offered only when some view has data for it; order fixed; footnote shown only when used; empty caption gets a fallback line |
| 2.1 | Cross-generation headline ("a third fewer bits than x264") | Numbers true, framing too broad | ours-c8g: VVC −36.3, AV2 −34.7, AV1 −30.9, HEVC −30.2 % BD-J against x264 medium psnr (44.8). Speeds: VVC 45.2, AV2 60.9, AV1 78.9, HEVC 83.1. Same-generation references: x265 medium −15.4 at 19.3, SVT-AV1 M10 −6.9 at 92.3, libvpx rt 7 0.0 at 83.2 against our VP9 −29.1 at 61.4 | Fixed: the headline states the setting (single-thread low-delay CBR, 1 s buffer, 300–1200 kbps at 720p30 scaled, 128 held-out clips, Graviton 4) and gives each format's own references, including where they are faster |
| 2.2 | Zero-line switch across pages | Unpublished pages only | Every live view uses x264 medium `--tune psnr` (`--tune ssim` for MS-SSIM) | No live change. Proposed: retire `web/results/` |
| 2.3 | `--strict-buffer` "exactly one buffer" | True | cost record: strict peaks up to 1.02 at the target and 2.18 at the stream's own rate. Live BP-4 data: at the target, worst peaks 1.00–1.01; at own rate, 15–42 % of points over one buffer, worst 2.94 | Fixed on the unpublished buffer page (`buffer_note.statement`, `buffer.js`). Also fixed on the **live** compliance page (`compliance.js strictNote`, computed from the view) and method page. Our ceiling is now compared with the references' 95th-percentile peaks, not their worst points |
| 2.4 | H.264 on VC-1K | True (live figures differ from the review's) | Live: H.264 medium −10.8 % held-out, **+6.6 %** on VC-1K (94 clips). x265 medium −27.3 against our HEVC −26.6 on VC-1K. (The review's −25.7 / +0.3 are the old unpublished charts') | Fixed in the README's "Where we're behind". Proposed: the same line on the live overview |
| 2.5 | "each format adds only its own syntax" | True | Transforms, loop filters, prediction modes and DEFAULT_PARAMS are per codec | Fixed: "each format plugs in its own syntax, transforms, prediction modes and loop filters" |
| 3, 4 | Cutting internal detail, consolidating the navigation, one source of truth, punchier headline pages, the README opening | Owner's call | | Proposed on `docs/copy-rewrite-1201` (below) |

## Status of the proposals

- Retire `web/results/`'s old generator: done (the results-site consolidation).
- README figures from the data: done (`readme_chart.py --readme`, checked in the eval suite).
- Research CLI flags: out of `help` and the site, listed by `nanocodec help --developer`.
- VP9 spatial layers over RTP in the demo: with the web-demo agent.
