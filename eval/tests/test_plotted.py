"""Every shipped preset is plotted: nceval.plotted is the one family list, and every
view and tool that plots families takes it from there (a hand-kept copy lost AV1
Veryfast and AV2 Faster from some views)."""

from nceval import plotted
from nceval.codecs import Codec
from nceval.ctc import conditions
from nceval.encoders.nanocodec import PRESETS_DIR, shipped_presets


def shipped_single_layer() -> set[str]:
    """Straight from the registry, independently of nceval.plotted."""
    names = set()
    for codec in Codec:
        for stem in shipped_presets(codec):
            if stem.startswith(("l2-", "l3-")):
                continue
            names.add(f"nanocodec-{codec.value}" + ("" if stem == "medium" else f"@{stem}"))
    return names


def test_every_shipped_preset_is_plotted():
    shipped = shipped_single_layer()
    assert set(plotted.own_names()) == shipped
    assert {e.name for e in conditions.OURS} == shipped  # the fixed-QP lens


def test_every_codec_has_an_order_a_label_and_a_bar():
    assert set(plotted.CODEC_ORDER) == set(Codec)
    assert set(plotted.CODEC_LABELS) == set(Codec) and set(plotted.BARS) == set(Codec)


def test_every_plotted_family_has_a_label_and_a_head_to_head_pair():
    labels = plotted.labels()
    selected = list(plotted.pairs())
    pairs = {ours for ours, _ in selected}
    known = set(plotted.plotted_names())
    for name in plotted.own_names():
        assert name in labels and name in pairs
    assert all(other in known for _, other in selected)


def test_a_new_preset_file_is_plotted_without_another_edit(tmp_path):
    for codec in Codec:
        (tmp_path / codec.value).mkdir()
        for stem in shipped_presets(codec, PRESETS_DIR)[1:]:
            (tmp_path / codec.value / f"{stem}.toml").write_text("")
    (tmp_path / "hevc" / "veryfast.toml").write_text("")
    names = plotted.own_names(tmp_path)
    assert "nanocodec-hevc@veryfast" in names
    assert plotted.labels(tmp_path)["nanocodec-hevc@veryfast"] == "HEVC Veryfast"
    pairs = plotted.pairs(tmp_path)
    assert ("nanocodec-hevc@veryfast", "nanocodec-hevc@faster") in pairs
    assert ("nanocodec-hevc@veryfast", "svtav1-m12") in pairs  # HEVC's bar
    # VP9 Veryfast's bar is now HEVC's own Veryfast, not its nearest slower rung
    assert ("nanocodec-vp9@veryfast", "nanocodec-hevc@veryfast") in pairs


def test_layered_presets_are_not_chart_points():
    assert not [n for n in plotted.own_names() if "@l2-" in n or "@l3-" in n]
