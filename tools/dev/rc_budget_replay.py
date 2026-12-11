#!/usr/bin/env python3
"""Budget replay of a plugged rate controller from its rate log: does it issue the budget it grants?

  rc_budget_replay.py LOG.rate.csv [LOG ...] [--fps 30] [--per-input]

Reads a rate log (`--rate-log`, `rate_control/traced.rs` CSV_HEADER) by column name. Per input it
takes the bits kept (`bytes`), the targets the controller issued (`target_bits`, pictures separated
by `|`) and the controller's own state after the input's advance (`controller_state`,
`RateControl::debug_state`: `name=value` pairs). From the state it reads `drain` (the channel's
bits per input) and `budget_share` (the input's budget in drains), when the controller reports
them; without `drain` the channel's bits per input are `target_bps / --fps`.

Prints per log, over inter inputs (keys are sized by their own policy) and in mean drains
(granted shows n/a where the controller reports no budget_share):
  granted   sum of budget_share x drain (the budget the controller says it grants),
  issued    sum of targets issued, and the largest running excess of issued over granted (a
            ladder spends unevenly within a chunk, so a few drains is normal; a growing excess
            is a leak),
  kept      sum of bits kept, and kept / issued (the size model's mean miss in bits),
and the controller's reported `debt` checked against the logged bits: from the first snapshot
on, each change of debt against the previous input's kept bits less this interval's drain (the
target times the time between the inputs' `time_us`, so rate switches and irregular input
intervals are followed), summed and normalised by the total drain, as the margin it implies: it should be the controller's own margin (1 % for RoleAllocator);
anything else means its ledger lost or invented bits. A leak (issued over granted) found this
way on 2026-12-06 was 358 k issued against 324 k granted over 149 inputs (chunk floor), not
visible in the stream's rate alone. `--per-input` prints the rows.
"""
import argparse
import csv
from pathlib import Path


def state_of(row: dict) -> dict:
    text = row.get("controller_state") or ""
    return {k: float(v) for k, v in (kv.split("=", 1) for kv in text.split(";") if "=" in kv)}


def targets_of(row: dict) -> float:
    return sum(float(t) for t in (row.get("target_bits") or "").split("|") if t)


def summarise(rows: list[dict], fps: float) -> dict:
    """The replay's figures for one log's rows (see the module doc), in bits; `granted` None
    where the controller reports no budget_share, `margin` None where it reports no debt."""
    granted = issued = kept = 0.
    has_grant = False
    excess = 0.
    total_drain = sum_inter_drain = 0.
    # The ledger check: from the first reported debt on, each snapshot against the one before,
    # the previous input's kept bits and this interval's own drain: the current target over the
    # time between the inputs (`time_us`; inputs need not arrive at the nominal rate), else the
    # nominal drain. budget_share stays in nominal drains, the controller's unit.
    previous = None
    previous_time = None
    paid = drained = 0.
    has_state = False
    for row in rows:
        state = state_of(row)
        has_state |= bool(state)
        drain = state.get("drain") or float(row["target_bps"]) / fps
        bits = float(row["bytes"]) * 8
        total_drain += drain
        time = float(row["time_us"]) if row.get("time_us") else None
        elapsed = (float(row["target_bps"]) * (time - previous_time) / 1e6
                   if time is not None and previous_time is not None else drain)
        previous_time = time
        if "debt" in state:
            if previous is not None:
                debt, previous_bits = previous
                paid += previous_bits - (state["debt"] - debt)
                drained += elapsed
            previous = (state["debt"], bits)
        else:
            previous = None
        if row["type"] != "Inter":
            continue
        target = targets_of(row)
        if "budget_share" in state:
            has_grant = True
            granted += state["budget_share"] * drain
        issued += target
        kept += bits
        sum_inter_drain += drain
        excess = max(excess, (issued - granted) / drain) if has_grant else excess
    return dict(has_state=has_state, granted=granted if has_grant else None, issued=issued,
                kept=kept, excess=excess if has_grant else None,
                mean_drain=total_drain / max(len(rows), 1),
                margin=1. - paid / drained if drained else None)


def replay(log: Path, fps: float, per_input: bool) -> None:
    rows = list(csv.DictReader(open(log)))
    if per_input:
        for row in rows:
            state = state_of(row)
            drain = state.get("drain") or float(row["target_bps"]) / fps
            share = state.get("budget_share")
            print(f"  {row['frame']:>5} {row['type']:5} grant "
                  + (f"{share:5.2f}" if share is not None else "  n/a")
                  + f" issued {targets_of(row) / drain:5.2f} kept {float(row['bytes']) * 8 / drain:5.2f}"
                  + "".join(f" {k}={v:.3f}" for k, v in state.items()))
    r = summarise(rows, fps)
    unit = r["mean_drain"]
    if not r["has_state"]:
        print(f"{log.name}: no controller_state (the controller reports none); inter inputs "
              f"issued {r['issued'] / unit:.1f}, kept {r['kept'] / unit:.1f} mean drains")
        return
    granted = ("n/a (no budget_share)" if r["granted"] is None else
               f"{r['granted'] / unit:.1f} ({r['issued'] / max(r['granted'], 1.):.3f} issued of granted; "
               f"largest running excess {r['excess']:.1f} drains)")
    print(f"{log.name}: inter inputs, in mean drains: granted {granted}, issued "
          f"{r['issued'] / unit:.1f}, kept {r['kept'] / unit:.1f} ({r['kept'] / max(r['issued'], 1.):.3f} "
          f"of issued); " + ("no reported debt" if r["margin"] is None else
                             f"reported debt implies a margin of {r['margin']:.2%}"))


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("logs", nargs="+", type=Path)
    ap.add_argument("--fps", type=float, default=30., help="for drains without a reported drain")
    ap.add_argument("--per-input", action="store_true")
    args = ap.parse_args()
    for log in args.logs:
        replay(log, args.fps, args.per_input)


if __name__ == "__main__":
    main()
