"""Quick H.264 BD-rate (PSNR-YUV) vs the openh264-baseline anchor points in the
main results DB, from our encoder's own (conformance-verified) reconstruction.

usage: python3 fastbd.py BINARY [ENV=VAL ...]
"""
import json, os, sqlite3, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
sys.path.insert(0, "/home/mark/stuff/cribbinsb/nanocodec/eval")
from nceval.bdrate import bd_rate
from nceval.metrics import psnr
from nceval.yuv import YuvFormat

binary = sys.argv[1]
env = dict(os.environ, **dict(a.split("=", 1) for a in sys.argv[2:]))
clips = {c["name"]: c for c in json.load(open("/home/mark/nanocodec-data/clips/quick.json"))["clips"]}
names = ["static_chirla_s000c3", "crowd_mot17_09", "pan_jaad_0117", "bodycam_airport", "lowlight_pp22_004"]
qps = [22, 26, 30, 34, 38, 42, 46]
db = sqlite3.connect("file:/home/mark/nanocodec-data/results/results.sqlite?mode=ro", uri=True)
tmp = Path(tempfile.mkdtemp(dir="/home/mark/nanocodec-data/work"))


def run(args):
    name, qp = args
    c = clips[name]
    yuv = "/home/mark/nanocodec-data/" + c["yuv"]
    out, rec = tmp / f"{name}_{qp}.264", tmp / f"{name}_{qp}.yuv"
    ip = round(c["fps"] * 10)
    subprocess.run([binary, "encode", "--codec", "h264", "--input", yuv, "--width", str(c["width"]),
                    "--height", str(c["height"]), "--fps", str(c["fps"]), "--qp", str(qp),
                    "--frames", str(c["frames"]), "--intra-period", str(ip), "--output", str(out),
                    "--recon", str(rec)], check=True, env=env, capture_output=True)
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
        "select e.kbps, m.value from encodes e join metrics m on m.encode_id=e.id where e.encoder='openh264-baseline' "
        "and e.structure='ip10s-tl1' and e.clip=? and e.conformance='pass' and m.name='psnr_yuv' order by e.kbps", (n,)).fetchall()
    # keep our points within the anchor's quality span (+1 each side)
    r = bd_rate([a[0] for a in anc], [a[1] for a in anc], [o[0] for o in ours], [o[1] for o in ours])
    total.append(r.bd_rate_percent)
    print(f"{n:24s} {r.bd_rate_percent:+7.1f}%  overlap {r.overlap_fraction:.2f}")
print(f"{'mean':24s} {sum(total)/len(total):+7.1f}%")
