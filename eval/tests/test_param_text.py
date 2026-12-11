"""Preset values reach the encoder exactly (encoders.nanocodec.param_text)."""
from nceval.encoders.nanocodec import param_text


def test_values_round_trip_and_short_ones_keep_their_form():
    for value in (1.3333334, 0.104975485, 277.3997809563062, 0.000301923024994135):
        assert float(param_text(value)) == value
    assert param_text(1.3333334) == "1.3333334"
    assert [param_text(v) for v in (2.0, 0.25, 1.3)] == ["2", "0.25", "1.3"]

