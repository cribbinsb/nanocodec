#!/usr/bin/env python3
"""What the remote timing sessions share (tools/dev/svc_timing.py, aws_decode_speed.py): the
clips' cached zstd archives, the platform note (CPU model, SIMD extensions, our dispatch tier),
the pinning check and the runtime libraries a box installs. Moved from the old charts' timing
tool (aws_timing.py, removed 2026-12-09 with the reconstruction-scoring path); unchanged.
"""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(1, str(Path(__file__).resolve().parents[2] / "eval"))
from aws_session import WORK_DIR  # noqa: E402

DATA = Path.home() / "nanocodec-data"
#: The timing sessions' clip archives (clip_archive): a capped cache of its own
#: (tools/dev/retention.toml work/aws-clip-cache, pruned by prune_clip_cache), outside
#: work/aws, which holds the durable ledger (until 2026-11-24 they sat in work/aws/cache:
#: 21 GiB that no tool could prune).
CLIP_CACHE = WORK_DIR.parent / "aws-clip-cache"
ZSTD_LEVEL = 12


def prune_clip_cache() -> int:
    """The archives, least recently used first, until the cache is within its cap
    (retention.toml), after the partials of sessions that died writing them; returns
    bytes freed. A live session's partial is left alone."""
    from nceval import retention
    cap = retention.cap_bytes(CLIP_CACHE, DATA)
    if cap is None or not CLIP_CACHE.is_dir():
        return 0
    freed = 0
    for partial in sorted(CLIP_CACHE.glob("*.partial-*")):  # a session that died writing it
        pid = partial.name.rsplit("-", 1)[-1]
        if pid.isdigit() and not Path(f"/proc/{pid}").exists() and \
                retention.guard(partial, "timing_box") is None:
            freed += partial.lstat().st_size
            partial.unlink()
    return freed + retention.prune_to_cap(sorted(CLIP_CACHE.glob("*.yuv.zst")), cap,
                                          "timing_box")[0]


def clip_archive(clip, frames: int) -> Path:
    """The clip's measured frames (from its start frame, decoded where it is stored
    encoded: nceval.clipframes, as its quality points read it), zstd-compressed, cached by
    clip name, start and length."""
    from nceval.clipframes import ClipFrames

    CLIP_CACHE.mkdir(parents=True, exist_ok=True)
    archive = CLIP_CACHE / f"{clip.name}-s{clip.start_frame}-{frames}f.yuv.zst"
    if archive.is_file():
        os.utime(archive)  # in use: the cache's eviction is least recently used first
    else:
        # one partial per process: sessions started side by side stage the same clips
        partial = archive.with_suffix(f".partial-{os.getpid()}")
        with ClipFrames(clip, frames, CLIP_CACHE) as source, open(source.reader(), "rb") as raw:
            subprocess.run(["zstd", "-q", "-T8", f"-{ZSTD_LEVEL}", "-f", "-o", str(partial)],
                           stdin=raw, check=True)
        partial.rename(archive)
    return archive
#: The SIMD extensions the site records with an x86 timing machine (/proc/cpuinfo names).
ISA_FLAGS = ("avx2", "avx512f", "avx512bw", "avx512vl", "avx512_vnni", "avx512ifma",
             "avx512vbmi", "avx512_vbmi2", "avx512_bf16")
#: nc-dsp's AVX-512 tier needs these (nc_dsp::cpu, avx512_supported); else AVX2.
OUR_AVX512_FLAGS = ("avx512f", "avx512bw", "avx512vl")
#: The SIMD extensions the site records with an Arm timing machine (/proc/cpuinfo
#: `Features` names); nc-dsp has one aarch64 tier, NEON (nc_dsp::cpu).
ARM_ISA_FLAGS = ("asimd", "asimddp", "i8mm", "sve", "sve2", "svei8mm", "bf16")


def isa_command(arch: str = "amd64") -> str:
    """Remote shell writing the platform note: the CPU model, its SIMD extensions
    (ISA_FLAGS, ARM_ISA_FLAGS on Arm) and the tier our encoder dispatches to; isa.txt
    keeps x264's and x265's and SVT-AV1's own capability lines (the references choose
    for themselves; libaom, libvpx and openh264 print none)."""
    if arch == "arm64":
        flags, flag_line, model = "|".join(ARM_ISA_FLAGS), "^Features", "lscpu | grep -m1 'Model name'"
        tier = "tier=neon; "
    else:
        flags, flag_line, model = "|".join(ISA_FLAGS), "^flags", "grep -m1 'model name' /proc/cpuinfo"
        ours = " && ".join(f"grep -qw {f} out/flags.txt" for f in OUR_AVX512_FLAGS)
        tier = f"tier=$({ours} && echo avx512 || echo avx2); "
    return (f"tr ' ' '\\n' < <(grep -m1 '{flag_line}' /proc/cpuinfo) | "
            f"grep -xE '{flags}' > out/flags.txt; " + tier +
            "head -c 6144 /dev/zero > out/blank.yuv; "  # one 64x64 I420 frame
            "bin/x264 --input-res 64x64 --frames 1 -o /dev/null out/blank.yuv 2>&1 "
            "| grep -i 'cpu capabilities' > out/isa.txt; "
            "[ ! -x bin/x265 ] || bin/x265 --input out/blank.yuv --input-res 64x64 --fps 30 "
            "--frames 1 -o /dev/null 2>&1 | grep -i 'cpu capabilities' >> out/isa.txt; "
            "timeout 60 bin/SvtAv1EncApp -w 64 -h 64 -n 1 -i out/blank.yuv -b /dev/null 2>&1 "
            "| grep -iE 'asm|cpu' >> out/isa.txt; " + (avx512_probe() if arch == "amd64" else "") +
            f"echo \"$({model} | cut -d: -f2 | xargs)"
            " (SIMD: $(paste -sd, out/flags.txt | sed 's/,/, /g'); nanocodec dispatches to "
            "its $tier tier)\" | tee out/platform.txt; rm -f out/blank.yuv")


def avx512_probe() -> str:
    """Remote shell asking each of our binaries for its AVX-512 tier (NC_DSP_ISA=avx512) on
    one blank frame and recording the answer in isa.txt: a CPU without the tier refuses it
    ("not supported by this CPU/build"), so the binary itself confirms it runs AVX2."""
    encode = ("encode --codec h264 --input out/blank.yuv --width 64 --height 64 --fps 30 "
              "--frames 1 --qp 30 --output /dev/null")
    return ("for b in bin/nanocodec*; do echo \"$b NC_DSP_ISA=avx512: $(NC_DSP_ISA=avx512 "
            f"\"$b\" {encode} 2>&1 >/dev/null | grep -o 'not supported by this CPU/build' "
            "|| echo accepted)\" >> out/isa.txt; done; ")


def pinning_command() -> str:
    """Remote shell writing how the timed thread sits (out/pinning.txt), from lscpu: on a
    2-vCPU box whose vCPUs are one core's two SMT threads (c6a.large), the timed thread
    shares its core with the system's; elsewhere each timed thread has a physical core."""
    return ("{ if [ \"$(nproc)$(lscpu | sed -n 's/^Thread(s) per core: *//p')\" = 22 ]; then "
            "echo 'one thread pinned to vCPU 1, the SMT sibling of vCPU 0 (left to the system)'; "
            "else echo 'one thread pinned to one physical core'; fi; } > out/pinning.txt")
#: Shared libraries a reference build needs that a fresh Ubuntu image may lack, by package
#: (the Jetson's aarch64 x265 links libnuma).
RUNTIME_PACKAGES = {"libnuma.so.1": "libnuma1"}


def runtime_libraries() -> str:
    """Remote shell installing RUNTIME_PACKAGES whose library the image lacks."""
    return "".join(f"{{ ldconfig -p | grep -q {lib} || {{ sudo apt-get -qq update && "
                   f"sudo DEBIAN_FRONTEND=noninteractive apt-get -qq install -y {package} "
                   f"> /dev/null; }}; }} && " for lib, package in RUNTIME_PACKAGES.items())

