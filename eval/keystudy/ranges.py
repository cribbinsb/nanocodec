"""Key-frame study: BD-rate of one rc_oracle arm against another over frame ranges.

    python3 eval/keystudy/ranges.py REPORT.json BASE_ARM TEST_ARM [--ranges 0-1,1-31,31-150,0-150]

The whole stream's rate is the axis; the quality of each range is the mean over
its frames of per-frame PSNR-YUV and VMAF v1 (the points the run kept in the
cloud point cache). MS-SSIM has no per-frame value in a point, so a range's J
here is the mean of the two BD-rates (full overlap), class-balanced.
"""
import json
import statistics
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nceval.bdrate import bd_rate  # noqa: E402

CACHE = Path.home() / "nanocodec-data/work/cloud-measure/realuse"


def load(report: dict, arm: str) -> dict:
    """{clip: [(kbps, frame_psnr_yuv, frame_vmaf_v1)]} for one arm, from the cache."""
    family_suffix = f"~{arm}"
    out: dict = {}
    frames = report["frames"]
    sub = f"f{frames}-ip" + ("300" if not report.get("key_seconds") else
                             str(int(report["key_seconds"] * 30)))
    targets = {(p["clip"], round(p["target_kbps"], 1)) for p in report["points"]
               if p["variant"] == arm}
    for path in (CACHE).glob(f"f{frames}-ip*/*/*{family_suffix}/*.json"):
        d = json.loads(path.read_text())
        if (d["clip"], round(d.get("target_kbps", -1), 1)) not in targets:
            continue
        if len(d.get("frame_psnr_yuv") or []) != frames:
            continue
        out.setdefault(d["clip"], {})[round(d["target_kbps"], 1)] = (
            d["kbps"], d["frame_psnr_yuv"], d["frame_vmaf_v1"])
    return {c: sorted(v.values()) for c, v in out.items()}


def main() -> None:
    report = json.loads(Path(sys.argv[1]).read_text())
    base, test = sys.argv[2], sys.argv[3]
    ranges = [tuple(map(int, r.split("-"))) for r in
              (sys.argv[5] if len(sys.argv) > 5 else "0-1,1-31,31-150,0-150").split(",")]
    classes = {p["clip"]: p["class"] for p in report["points"]}
    a, b = load(report, base), load(report, test)
    for lo, hi in ranges:
        by_class: dict = {}
        for clip in sorted(set(a) & set(b)):
            terms = []
            for m in (1, 2):
                qa = [statistics.fmean(p[m][lo:hi]) for p in a[clip]]
                qb = [statistics.fmean(p[m][lo:hi]) for p in b[clip]]
                v = bd_rate([p[0] for p in a[clip]], qa, [p[0] for p in b[clip]], qb).bd_rate_percent
                if v is not None:
                    terms.append(v)
            if len(terms) == 2:
                by_class.setdefault(classes[clip], []).append(statistics.fmean(terms))
        means = {c: statistics.fmean(v) for c, v in by_class.items()}
        n = sum(len(v) for v in by_class.values())
        j = statistics.fmean(means.values()) if means else float("nan")
        print(f"{test} vs {base} frames {lo}-{hi}: J(PSNR-YUV,VMAF) {j:+.2f} % n={n}  "
              + " ".join(f"{c} {v:+.1f}" for c, v in sorted(means.items())))


if __name__ == "__main__":
    main()
