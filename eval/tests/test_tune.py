"""Tuning must not hide unmeasurable clips or reuse anchors after a rebuild."""

import argparse
import json
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import MagicMock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nceval import tune


class TuningGuards(unittest.TestCase):
    def test_front_filters_constraints_before_dominance(self):
        def trial(number, values, constraint=(0, 0), state=tune.optuna.trial.TrialState.COMPLETE):
            return SimpleNamespace(number=number, values=values, state=state,
                                   user_attrs={'constraint': constraint})

        trials = [trial(0, [-5, -3, 0.9]),
                  trial(1, [-10, -8, 0.8], constraint=(1, -2)),
                  trial(2, [-4, -2, 1.0]),
                  trial(3, [-8, -1, 1.0]),
                  trial(4, None, state=tune.optuna.trial.TrialState.RUNNING),
                  trial(5, [-5, -3, 0.9])]
        self.assertEqual([t.number for t in tune.feasible_front(trials)], [0, 3, 5])

    def test_key_cost_is_separated_and_amortised(self):
        clips = [SimpleNamespace(name=name) for name in tune.COST_CLIPS]
        # Two clips: I/P costs 200/100M and 400/200M, respectively.
        with patch.object(tune, 'load_clips', return_value=clips), \
             patch.object(tune, 'instructions', side_effect=[200_000_000, 1_400_000_000,
                                                            400_000_000, 2_800_000_000]):
            cost = tune.instruction_cost(Path('/binary'), tune.Codec.H264, {}, Path('/work'))
        self.assertEqual(cost.p, 150)
        self.assertEqual(cost.key, 300)
        self.assertEqual(cost.per_frame(1), 300)
        self.assertEqual(cost.per_frame(60), 152.5)
        self.assertEqual(cost.per_frame(300), 150.5)

    def test_missing_quality_overlap_rejects_whole_trial(self):
        anchor = tune.Curve([100, 200, 400, 800], [30, 33, 36, 40], [60, 65, 70, 80])
        disjoint = tune.Curve([100, 200, 400, 800], [41, 42, 43, 44], [81, 82, 83, 84])
        for metric in ('psnr', 'vmaf_neg'):
            with self.assertRaisesRegex(ValueError, 'bad_clip.*overlap'):
                tune.bd_by_clip({'good_clip': anchor, 'bad_clip': disjoint},
                                {'good_clip': anchor, 'bad_clip': anchor}, metric)

    def test_rebuilding_same_binary_path_requires_new_study(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            binary = root / 'nanocodec'
            binary.write_bytes(b'build one')
            args = argparse.Namespace(codec='h264', binary=str(binary), params='test.value',
                                      study='guard-test', seed=1, trials=0, workers=1)
            study = MagicMock()
            study.trials = []
            base = tune.Evaluation({}, 1.0)
            with patch.object(tune, 'TUNING_DIR', root), \
                 patch.object(tune, 'specs_of', return_value={'test.value': (1, 0, 2)}), \
                 patch.object(tune, 'proxy_clips', return_value=[]), \
                 patch.object(tune, 'evaluate', return_value=base) as evaluate, \
                 patch.object(tune.optuna, 'create_study', return_value=study), \
                 patch.object(tune, 'print_front'):
                tune.search(args)
                tune.search(args)  # same build: cached anchor is reused
                self.assertEqual(evaluate.call_count, 1)
                binary.write_bytes(b'build two')
                with self.assertRaisesRegex(SystemExit, 'new --study'):
                    tune.search(args)
                self.assertEqual(evaluate.call_count, 1)

    def test_unreliable_overlap_rejects_trial(self):
        a = tune.Curve([100, 200, 400, 800], [30, 33, 36, 40], [60, 65, 70, 80])
        t = tune.Curve([100, 200, 400, 800], [39.9, 43, 46, 50], [79.9, 85, 90, 95])
        for metric in ('psnr', 'vmaf_neg'):
            with self.assertRaisesRegex(ValueError, 'bad_clip.*overlap'):
                tune.bd_by_clip({'bad_clip': t}, {'bad_clip': a}, metric)

    def test_retired_study_cannot_write_presets(self):
        study = SimpleNamespace(user_attrs={'retired_reason': 'outside rate ceiling'})
        with patch.object(tune.optuna, 'load_study', return_value=study):
            with self.assertRaisesRegex(SystemExit, 'retired study.*rate ceiling'):
                tune.write_presets(argparse.Namespace(study='retired'))

    def test_legacy_anchor_is_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            binary = root / 'nanocodec'
            binary.write_bytes(b'build')
            (root / 'legacy.anchor.json').write_text(json.dumps({'binary': str(binary)}))
            args = argparse.Namespace(codec='h264', binary=str(binary), params='test.value',
                                      study='legacy')
            with patch.object(tune, 'TUNING_DIR', root), \
                 patch.object(tune, 'specs_of', return_value={'test.value': (1, 0, 2)}), \
                 patch.object(tune, 'proxy_clips', return_value=[]):
                with self.assertRaisesRegex(SystemExit, 'new --study'):
                    tune.search(args)


if __name__ == '__main__':
    unittest.main()
