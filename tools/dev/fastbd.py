"""Quick BD-rate (PSNR-YUV) of a nanocodec build vs anchor points already in
the main results DB, from our encoder's own reconstruction (bit-exact with
the decoders, checked by the conformance suite), quick clips, 10 s IP.

usage: python3 -I fastbd.py CODEC ANCHOR BINARY [ENV=VAL | name=value ...]
  ENV=VAL with an upper-case name sets an environment variable; a lower-case
  dotted name=value is passed as `--param name=value` (see `nanocodec params`).
  e.g. fastbd.py av1 svtav1-m12 targets/av1/release/nanocodec NC_FOO=1
"""
import json, os, sqlite3, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "eval"))
from nceval.bdrate import bd_rate
from nceval.metrics import psnr
from nceval.yuv import YuvFormat

codec, anchor, binary = sys.argv[1:4]
settings = [a.split("=", 1) for a in sys.argv[4:]]
env = dict(os.environ, **{k: v for k, v in settings if k.isupper()})
param_args = [x for k, v in settings if not k.isupper() for x in ("--param", f"{k}={v}")]
SUFFIX = {"h264": ".264", "hevc": ".hevc", "av1": ".ivf"}
QUANTIZERS = {"h264": [22, 26, 30, 34, 38, 42, 46], "hevc": [22, 26, 30, 34, 38, 42, 46],
              "av1": [40, 65, 90, 115, 140, 165, 190, 215, 240]}
clips = {c["name"]: c for c in json.load(open("/home/mark/nanocodec-data/clips/quick.json"))["clips"]}
names = ["static_chirla_s000c3", "crowd_mot17_09", "pan_jaad_0117", "bodycam_airport", "lowlight_pp22_004"]
qps = QUANTIZERS[codec]
db = sqlite3.connect("file:/home/mark/nanocodec-data/results/results.sqlite?mode=ro", uri=True)
tmp = Path(tempfile.mkdtemp(dir="/home/mark/nanocodec-data/work"))


def run(args):
    name, qp = args
    c = clips[name]
    yuv = "/home/mark/nanocodec-data/" + c["yuv"]
    out, rec = tmp / f"{name}_{qp}{SUFFIX[codec]}", tmp / f"{name}_{qp}.yuv"
    ip = round(c["fps"] * 10)
    subprocess.run([binary, "encode", "--codec", codec, "--input", yuv, "--width", str(c["width"]),
                    "--height", str(c["height"]), "--fps", str(c["fps"]), "--qp", str(qp),
                    "--frames", str(c["frames"]), "--intra-period", str(ip), "--output", str(out),
                    "--recon", str(rec), *param_args], check=True, env=env, capture_output=True)
    kbps = out.stat().st_size * 8 / 1000 / (c["frames"] / c["fps"])
    q = psnr(Path(yuv), rec, YuvFormat(c["width"], c["height"])).summary["psnr_yuv"]
    out.unlink(); rec.unlink()
    return name, kbps, q


with ThreadPoolExecutor(6) as ex:
    res = list(ex.map(run, [(n, q) for n in names for q in qps]))
tmp.rmdir()
total = []
for n in names:
    ours = sorted((k, q) for nn, k, q in res if nn == n)
    anc = db.execute(
        "select e.kbps, m.value from encodes e join metrics m on m.encode_id=e.id where e.encoder=? "
        "and e.structure='ip10s-tl1' and e.clip=? and e.conformance='pass' and m.name='psnr_yuv' order by e.kbps", (anchor, n)).fetchall()
    # keep our points within the anchor's quality span (+1 each side)
    r = bd_rate([a[0] for a in anc], [a[1] for a in anc], [o[0] for o in ours], [o[1] for o in ours])
    if r.bd_rate_percent is None:
        print(f"{n:24s}     n/a  (no quality overlap)")
        continue
    total.append(r.bd_rate_percent)
    print(f"{n:24s} {r.bd_rate_percent:+7.1f}%  overlap {r.overlap_fraction:.2f}")
print(f"{'mean':24s} {sum(total)/len(total):+7.1f}%")
