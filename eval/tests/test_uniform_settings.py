"""The uniform-settings landing check (tools/ci/check_uniform_settings.py) and its value model
(tools/ci/uniform_settings_model.py): reasons on pins, role rows, the shrink-only allowlist,
codec identity in shared code, and the shipped tree against its allowlist."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "ci"))
import check_uniform_settings as check  # noqa: E402
import uniform_settings_model as model  # noqa: E402

E = model.Source(1.0, "engine")


def pin(value, comment="", origin="crates/nc-encoder/presets/x/fast.toml:1"):
    return model.Source(value, origin, comment)


def toy(values_by_codec, rungs=("faster", "fast", "medium")):
    """A model of one row `decision.x` (engine 1) from {codec: [source per rung]}."""
    rung_map = {c: list(rungs) for c in model.CODECS}
    values = {"decision.x": {(c, r): (values_by_codec.get(c) or [E] * len(rungs))[i]
                             for c in model.CODECS for i, r in enumerate(rungs)}}
    return model.Model({"decision.x": E}, rung_map, values)


def test_a_reason_sits_on_the_pin_or_the_comment_lines_directly_above():
    text = ("# Codec reason: H.264 has no such syntax\ndecision.a = 0\n"
            "decision.b = 0  # Measured: fast, score -0.5 [-0.8, -0.2], 2026-12-04\n"
            "# Measured: about c only\ndecision.c = 1\ndecision.d = 1\n")
    found = model.toml_layer(text, "p.toml")
    assert found["decision.a"].reason.startswith("Codec reason:")
    assert found["decision.b"].reason.startswith("Measured:")
    assert found["decision.c"].reason and found["decision.d"].reason is None
    assert "about c only" in found["decision.d"].context  # read, never a tag


def test_default_params_entries_take_their_own_comment():
    text = ('const DEFAULT_PARAMS: &[(&str, f32)] = &[\n'
            '    // Codec reason: tied to cu_skip_flag\n    ("decision.a", 0.0),\n'
            '    ("decision.b", nc::X as f32), // plain\n];\n')
    found = model.defaults_layer(text, "b.rs", {"X": 2.0})
    assert found["decision.a"].reason and found["decision.a"].value == 0.0
    assert found["decision.b"].value == 2.0 and found["decision.b"].reason is None


def test_identical_values_are_no_difference():
    assert check.differences(toy({}), repo=Path("/nonexistent")) == []


def test_one_codec_off_the_majority_is_its_deviation():
    m = toy({"hevc": [pin(0.0), E, E]})
    (diff, explained), = check.codec_differences(m, "decision.x")
    assert (diff.where, diff.detail, explained) == ("faster", "hevc", False)
    m = toy({"hevc": [pin(0.0, "Codec reason: HEVC cu_skip_flag"), E, E]})
    assert check.codec_differences(m, "decision.x")[0][1]


def test_a_non_monotone_ladder_is_found_and_a_tag_explains_it():
    m = toy({"av1": [pin(0.0), E, pin(0.0)]}, rungs=("faster", "fast", "medium"))
    ladders = check.ladder_differences(m, "decision.x")
    assert [(d.where, e) for d, e in ladders] == [("av1", False)]
    m = toy({"av1": [pin(0.0), E, pin(0.0, "Measured: medium +0.4 [+0.1, +0.7] 2026-12-01")]})
    assert check.ladder_differences(m, "decision.x")[0][1]


def test_the_slowest_bundle_explains_its_own_values():
    bundle = model.Source(2.0, f"{model.SLOWEST_BUNDLE}:3")
    m = toy({"h264": [E, E, bundle]})
    assert all(e for _, e in check.codec_differences(m, "decision.x"))


def test_the_allowlist_only_shrinks():
    diff = check.Difference("codecs", "decision.x", "fast", "av1,hevc")
    listed = {diff.key: diff}
    assert check.problems([(diff, False)], listed) == []
    assert "new unexplained" in check.problems([(diff, False)], {})[0]
    grown = check.Difference("codecs", "decision.x", "fast", "av1,hevc,vp9")
    assert "grew" in check.problems([(grown, False)], listed)[0]
    shrunk = check.Difference("codecs", "decision.x", "fast", "av1")
    assert "shrank" in check.problems([(shrunk, False)], listed)[0]
    assert "no longer" in check.problems([], listed)[0]
    assert "no longer" in check.problems([(diff, True)], listed)[0]  # now explained


def test_codec_identity_in_shared_code_is_counted_outside_tests(tmp_path):
    src = tmp_path / "crates" / "nc-encoder" / "src"
    src.mkdir(parents=True)
    (src / "policy.rs").write_text(
        "fn f(c: Codec) -> bool {\n    c == Codec::Av1\n}\n"
        "#[cfg(test)]\nmod tests {\n    fn g() { let _ = Codec::Hevc; }\n}\n")
    (tmp_path / "crates" / "nc-analysis" / "src").mkdir(parents=True)
    (diff, explained), = check.identity_differences(tmp_path)
    assert (diff.name, diff.detail, explained) == ("crates/nc-encoder/src/policy.rs", "1", False)


def test_role_rows_fall_back_to_the_base_value():
    m = model.build()
    for (codec, rung), source in m.values["nonbase.analysis.window_half_width"].items():
        if source.origin == m.values["analysis.window_half_width"][(codec, rung)].origin:
            assert source == m.values["analysis.window_half_width"][(codec, rung)]
    assert m.values["nonbase.analysis.window_half_width"][("h264", "veryfast")].value == 1.0


def test_the_shipped_tree_matches_its_allowlist():
    found = check.differences()
    assert found and check.problems(found, check.read_allowlist()) == []


TRAIT = ("pub fn qp_quantizer_step(qp: u8) -> f32 { 1.0 }\n"
         "// fn commented_hook\n"
         "pub trait CodecBackend {\n    fn planner_leaf_bits(&self) -> f32;\n"
         "    /* fn removed_hook(&self); */\n"
         "    fn with_body(&self) { fn nested_helper() {} }\n}\n")
IDEAS = frozenset({"planner-leaf-bits-on-hevc"})


def test_an_unscreened_tag_needs_its_date_hook_and_tracking_item():
    full = ("Unscreened: 2026-12-04 hook `planner_leaf_bits` implemented, effect not yet "
            "measured; tracking: planner-leaf-bits-on-hevc. More text.")
    assert model.unscreened_complete(full, TRAIT, IDEAS)
    # Split over comment lines as a pin's comment is read.
    assert model.unscreened_complete(full.replace(" hook ", "\n hook "), TRAIT, IDEAS)
    for broken in (
        "Unscreened:",
        "Unscreened: 2026-12-04 hook implemented, effect not yet measured.",
        full.replace("2026-12-04", "2026-13-04"),
        full.replace("planner_leaf_bits", "no_such_hook"),
        full.replace("; tracking: planner-leaf-bits-on-hevc", ""),
        # A free function of the trait file, a commented name and a nested helper are no
        # trait items.
        full.replace("planner_leaf_bits", "qp_quantizer_step"),
        full.replace("planner_leaf_bits", "commented_hook"),
        full.replace("planner_leaf_bits", "nested_helper"),
        # A hook deleted with its signature left in a block comment.
        full.replace("planner_leaf_bits", "removed_hook"),
        # A tracking item the ledger has no idea record of.
        full.replace("planner-leaf-bits-on-hevc", "does-not-exist-9876"),
    ):
        assert not model.unscreened_complete(broken, TRAIT, IDEAS), broken


def test_without_the_spool_the_tracking_item_is_checked_for_form_only():
    tag = ("Unscreened: 2026-12-04 hook `planner_leaf_bits` implemented, effect not yet "
           "measured; tracking: does-not-exist-9876.")
    assert model.unscreened_complete(tag, TRAIT, None)
    assert not model.unscreened_complete(tag.replace("planner_leaf_bits", "qp_quantizer_step"),
                                         TRAIT, None)


def test_the_shipped_pins_resolve_against_the_ledger():
    """The real trait declares each shipped pin's hook; where this machine has the spool, its
    tracking item is an idea record (the review's two: lambda headroom, planner leaf bits)."""
    items = model.backend_defaults.declared_items(model.TRAIT_FILE.read_text())
    assert {"planner_leaf_bits", "SUPPORTS_LAMBDA_HEADROOM"} <= items
    ideas = model.tracked_ideas()
    if ideas is not None:
        assert {"planner-leaf-bits-on-hevc", "lambda-headroom-on-vvc-and-av2"} <= ideas


def test_a_bare_unscreened_tag_explains_nothing():
    m = toy({"hevc": [pin(0.0, "Unscreened: 2026-12-04 hook implemented, effect not yet measured."), E, E]})
    assert not check.codec_differences(m, "decision.x")[0][1]
    tagged = ("Unscreened: 2026-12-04 hook `planner_leaf_bits` implemented, effect not yet "
              "measured; tracking: planner-leaf-bits-on-hevc.")
    m = toy({"hevc": [pin(0.0, tagged), E, E]})
    assert check.codec_differences(m, "decision.x")[0][1]
    # The reviewer's annotation: a free function of the trait file and an unknown item.
    fake = ("Unscreened: 2026-12-04 hook `qp_quantizer_step` implemented, effect not yet "
            "measured; tracking: does-not-exist-9876.")
    m = toy({"hevc": [pin(0.0, fake), E, E]})
    assert not check.codec_differences(m, "decision.x")[0][1]
