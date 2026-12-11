"""The check the dev screens run before they code anything: that a candidate's parameter names
exist in the binary (`check_known`; tools/bench/devscreen.py, fastfront.py).
"""

from __future__ import annotations

from pathlib import Path

from . import levers

#: Overlay prefixes of a registered parameter (nc-encoder `frame_role.rs` non-base and key
#: frame values, `effort_class.rs` light-superblock values): `light.x` is known when `x` is.
OVERLAY_PREFIXES = ("nonbase.", "key.", "light.")


def base_name(name: str) -> str:
    """The registered parameter an overlay name (`light.planner.lambda_scale`) sets."""
    for prefix in OVERLAY_PREFIXES:
        if name.startswith(prefix):
            return name[len(prefix):]
    return name


def check_known(binary: Path, codec: str, params: dict[str, float]) -> None:
    """Refuse parameter names the binary does not register (a typo or unlanded code)."""
    known = levers.codec_defaults(binary, codec)
    if known is None:
        raise SystemExit(f"{binary}: cannot list its parameters (`nanocodec params`)")
    unknown = [n for n in params if base_name(n) not in known]
    if unknown:
        raise SystemExit(f"{codec}: {binary} has no parameter {', '.join(unknown)} (land the "
                         f"code default-off first)")


