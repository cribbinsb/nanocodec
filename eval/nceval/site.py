"""The usage pages' example sources, and the files the public mirror holds back.

The usage pages (web/docs/) show the compiled and tested example code itself: this copies
the example sources into web/docs/examples/. The results pages (web/results/) have one
generator of their own, tools/bench/preview.py, which writes web/results/data from the
benchmark reports.

    python3 -m nceval.site                       # copy the examples into web/docs/examples
    python3 -m nceval.site --check               # exit 1 (listing the files) if a copy is out of date
    python3 -m nceval.site --changed-since REF   # copy only if an input changed since REF (land.sh)
    python3 -m nceval.site --unpublished-paths   # held-back files (publish_public.py)
    python3 -m nceval.site --outputs             # each copy and its source, tab-separated (land.sh)
"""

from __future__ import annotations

import argparse
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
DOCS_EXAMPLES = REPO / "web" / "docs" / "examples"
#: The sources the usage pages show: crates/nc-capi/examples/roundtrip.c is built
#: and run by tools/ci/capi_check.sh, the Rust example by the workspace tests.
DOCS_SOURCES = {
    "roundtrip.c": "crates/nc-capi/examples/roundtrip.c",
    "nanocodec.h": "crates/nc-capi/include/nanocodec.h",
    "encode_decode.rs": "crates/nc-h264/examples/encode_decode.rs",
}


@dataclass(frozen=True)
class Dataset:
    """An outside dataset whose result files live in this repository. `published` False
    holds it back: the public mirror (~/nanocodec-data/work/overnight/publish_public.py,
    through `--unpublished-paths`) leaves out its files (`files`, git pathspec globs).
    Setting it True publishes them with the next mirror run."""
    name: str
    published: bool
    files: tuple[str, ...]


#: Outside datasets. VC-1K is non-commercial and shows participants' faces: its numbers and
#: clip names only are published, never a frame or stream. Published with release 0.4.0
#: (owner, 2026-11-18).
DATASETS = {
    "vc1k": Dataset(name="VC-1K (phone video calls)", published=True,
                    files=("docs/results/*vc1k*", "eval/clipset/vc1k.json",
                           "eval/clipset/vc1k_excluded.json")),
}

#: Outside datasets' development clips (screening pool only): never published, whatever
#: their dataset's `published` says. VC-1K's dev set (eval/clipset/select_vc1k.py --dev).
DEV_ONLY_FILES = ("eval/clipset/vc1k_dev*.json",)


def unpublished_paths() -> list[str]:
    """The files (git pathspec globs) the public mirror leaves out: the held-back
    datasets' results and every development clip selection."""
    return [*(path for d in DATASETS.values() if not d.published for path in d.files),
            *DEV_ONLY_FILES]


def outputs() -> dict[Path, str]:
    """Every copied file and its content."""
    return {DOCS_EXAMPLES / name: (REPO / source).read_text()
            for name, source in DOCS_SOURCES.items()}


def stale(files: dict[Path, str]) -> list[Path]:
    return [p for p, text in files.items() if not p.is_file() or p.read_text() != text]


#: Paths (repository-relative prefixes) the copies come from, and the copies themselves.
INPUTS = ("web/docs/examples/", *DOCS_SOURCES.values())


def inputs_changed(ref: str) -> bool:
    """Whether a path in INPUTS differs between ref and the work tree's HEAD."""
    changed = subprocess.run(["git", "diff", "--name-only", "--no-renames", ref, "HEAD"], cwd=REPO,
                             check=True, capture_output=True, text=True).stdout.split()
    return any(path.startswith(INPUTS) for path in changed)


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="exit 1 if a copy is out of date; write nothing")
    parser.add_argument("--unpublished-paths", action="store_true",
                        help="print the held-back files (git pathspec globs), one per line, "
                             "for the public mirror; write nothing")
    parser.add_argument("--outputs", action="store_true",
                        help="print each copy and its source (repository-relative, "
                             "tab-separated), one per line: the only files land.sh commits "
                             "for this generator; write nothing")
    parser.add_argument("--changed-since", metavar="REF",
                        help="do nothing unless an input (INPUTS) changed since REF")
    args = parser.parse_args(argv)
    if args.unpublished_paths:
        print("\n".join(unpublished_paths()))
        return
    if args.outputs:
        examples = DOCS_EXAMPLES.relative_to(REPO)
        print("\n".join(f"{examples / name}\t{source}" for name, source in DOCS_SOURCES.items()))
        return
    if args.changed_since and not inputs_changed(args.changed_since):
        return
    files = outputs()
    out_of_date = stale(files)
    if args.check:
        for path in out_of_date:
            print(f"out of date: {path.relative_to(REPO)} (run python3 -m nceval.site)")
        sys.exit(1 if out_of_date else 0)
    for path in out_of_date:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(files[path])
        print(f"wrote {path.relative_to(REPO)}")


if __name__ == "__main__":
    main()
