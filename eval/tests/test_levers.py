"""The lever ledger: rows, dedup, staleness and replay verdicts, and the ideas beside them."""

from nceval import levers


def adopt_row():
    """A quality row as the retired screens wrote one (HEVC medium, inter rounding 100)."""
    return levers.make_row(codec="hevc", base="medium", rate="cbr",
                           overrides={"hevc.inter_rounding": 100.0}, level="L3",
                           draw="2026-11-15", n=27, frames=150, j=-0.8, lo=-1.2, hi=-0.4,
                           psnr=-1.0, vmaf=-2.0, msssim=-0.5, guards=[], k=0.6,
                           verdict="better", commit="abc", source="x.json", kind="live")


def test_append_dedups(tmp_path):
    row = adopt_row()
    path = tmp_path / "l.jsonl"
    assert levers.append([row, row], path) == 1
    assert levers.append([row], path) == 0


def test_staleness_and_replay_verdicts():
    row = {**adopt_row(), "base_values": {"hevc.inter_rounding": 128.0}, "x86_pct": 2.0}
    assert levers.base_status(row, {"hevc.inter_rounding": 128.0}) == "current"
    assert levers.base_status(row, {"hevc.inter_rounding": 120.0}) == "stale"
    assert levers.base_status(row, {"hevc.inter_rounding": 100.0}) == "in-base"
    assert levers.decide(row, 0.03) == "better"  # -0.8 + 0.06
    assert levers.decide(row, 0.6) == "ambiguous"  # -0.8 + 1.2 = +0.4, lo -0.0


def test_ideas_live_beside_rows_and_revisions_carry_fields_over(tmp_path, monkeypatch, capsys):
    from nceval import levers_ideas
    spool = tmp_path / "spool.jsonl"
    monkeypatch.setenv(levers.SPOOL_ENV, str(spool))
    monkeypatch.setattr(levers, "LEDGER", tmp_path / "ledger.jsonl")
    row = adopt_row()
    levers.append([row], spool)
    levers.main(["ideas", "add", "--name", "Inter rounding 100", "--what", "causal TPL try",
                 "--outcome", "held", "--codec", "hevc", "--link", "inter_rounding"])
    levers.main(["ideas", "add", "--idea", "inter-rounding-100", "--outcome", "rejected",
                 "--reason", "L3 J +0.4"])
    assert [r["id"] for r in levers.read_rows(spool)] == [row["id"]]
    [idea] = levers_ideas.load_ideas()
    assert idea["outcome"] == "rejected" and idea["what"] == "causal TPL try"
    assert idea["rows"] == [row["id"]] and idea["codecs"] == ["hevc"]
    capsys.readouterr()
    levers.main(["ideas", "search", "tpl", "--outcome", "rejected"])
    assert "inter-rounding-100" in capsys.readouterr().out
    levers.main(["ideas", "search", "tpl", "--outcome", "adopted"])
    assert "inter-rounding-100" not in capsys.readouterr().out


def test_sync_copies_ideas_and_leaves_measurements_in_the_spool(tmp_path, monkeypatch):
    from nceval import levers_ideas
    spool, ledger = tmp_path / "spool.jsonl", tmp_path / "ledger.jsonl"
    monkeypatch.setenv(levers.SPOOL_ENV, str(spool))
    monkeypatch.setattr(levers, "LEDGER", ledger)
    levers.append([adopt_row()], spool)
    levers.main(["ideas", "add", "--name", "Inter rounding 100", "--what", "causal TPL try",
                 "--outcome", "held", "--codec", "hevc"])
    levers.main(["sync"])
    levers.main(["sync"])  # a second run adds nothing
    assert levers.read_rows(ledger) == []
    assert len(levers_ideas.read_ideas(ledger)) == 1
    assert len(levers.read_rows(spool)) == 1
