"""AV2 adapter uses final AVM quantizer controls and bounded low-delay settings."""
from pathlib import Path
from unittest.mock import patch

import pytest
from nceval.clips import Clip
from nceval.codecs import Codec
from nceval.encoders.anchors import AvmLowDelay
from nceval.encoders.base import CodingStructure, EncodeJob
from nceval.sweep import payload_bytes


def test_final_avm_quantizers_and_low_delay():
    clip = Clip('synthetic', Path('/in.yuv'), 16, 16, 30, 3, 1000, 'synthetic_noise', 'train')
    encoder = AvmLowDelay(9)
    with patch('nceval.encoders.anchors.find_tool', return_value=Path('/avmenc')):
        cmd = encoder.command(EncodeJob(clip, 140, CodingStructure(2), 3, Path('/out.ivf')), None)
        assert '--qp=140' in cmd and '--min-qp=140' in cmd and '--max-qp=140' in cmd
        assert '--min-q=140' not in cmd
        assert '--lag-in-frames=0' in cmd and '--auto-alt-ref=0' in cmd
        assert '--enable-fwd-kf=0' in cmd and '--threads=1' in cmd
        with pytest.raises(ValueError, match='temporal layers'):
            encoder.command(EncodeJob(clip, 140, CodingStructure(2, 2), 3, Path('/out.ivf')), None)
        with pytest.raises(ValueError, match='quantizer'):
            encoder.command(EncodeJob(clip, 256, CodingStructure(2), 3, Path('/out.ivf')), None)


def test_av2_payload_excludes_ivf_overhead(tmp_path):
    stream = tmp_path / 'av2.ivf'
    stream.write_bytes(bytes(100))
    assert payload_bytes(stream, Codec.AV2, 2) == 44
