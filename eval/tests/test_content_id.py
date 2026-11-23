"""nceval.content_id: the disjointness rule catches the PGO / AOM-CTC A2 collision."""
from nceval.content_id import content_id, overlaps, shoot, source_overlaps

PGO = ["720p50_parkrun_ter", "old_town_cross_420_720p50", "in_to_tree_420_720p50",
       "ducks_take_off_420_720p50"]


def test_same_content_under_two_names():
    assert content_id("OldTownCross_1920x1080p50.y4m") == content_id("old_town_cross_420_720p50")
    assert content_id("720p50_parkrun_ter") == "park_run"


def test_pgo_training_overlaps_aom_ctc_a2():
    a2 = ["OldTownCross_1920x1080p50.y4m", "CrowdRun_1920x1080p50.y4m",
          "Boat_1920x1080_5994_10bit_420.y4m"]
    found = overlaps(PGO, a2)
    assert ("old_town_cross_420_720p50", "OldTownCross_1920x1080p50.y4m") in found
    # CrowdRun is another content of the same shoot as the training clips
    assert any(y.startswith("CrowdRun") for _, y in found)
    assert not any(y.startswith("Boat") for _, y in found)


def test_unrelated_names_do_not_collide():
    assert shoot("Johnny_1280x720_60") != shoot("KristenAndSara_1280x720_60")
    assert overlaps(["ho_caltech_set02_v003"], ["ho_caltech_set07_v008"]) == []


def test_parkrun_shares_a_shoot_with_ctc_stockholm():
    found = overlaps(["720p50_parkrun_ter"], ["Stockholm_640x360_5994", "Johnny_1280x720_60"])
    assert found == [("720p50_parkrun_ter", "Stockholm_640x360_5994")]


def test_same_source_file_under_two_names():
    a = [{"name": "ho_x", "source": "/mldata/video/a.mp4"}]
    b = [{"name": "pool_y", "source": "/mldata/video/a.mp4"}, {"name": "z", "source": "/b.mp4"}]
    assert source_overlaps(a, b) == [("ho_x", "pool_y")]
