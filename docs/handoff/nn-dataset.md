# nn dataset (labelled encoder decisions for learned models)

What it is: the training and judging data of the learned search work
(nn-lead's per-superblock policy, the probe agent's trial gate, nn-fast's
distillation). Bitstreams stay standard; the models only make encoder
decisions.

- **Schema:** [../analysis/nn-dataset-schema.md](../analysis/nn-dataset-schema.md).
- **Writer:** the encoder itself, `nanocodec encode --label-dump DIR
  [--label-tool NAME:PARAM=VALUE,...]`.
  - `crates/nc-encoder/src/labels.rs` holds the records and features.
  - `rd_split.rs` holds the node hooks; `encoder.rs` holds the superblock
    and tool trials.
  - `crates/nc-cli/src/label_dump.rs` writes the `.npy` columns.
  - With the dump off, nothing changes.
  - With it on, the stream must equal the plain encode's. Every shard is
    checked for that.
- **Reader:** `eval/nceval/nndata` is the only way to read it. It provides
  the loader, the validator, the generator with quarantine, versions with
  a manifest, splits by source group, quality comparisons, and the card.
  The tests are in `eval/tests/test_nndata.py`.
- **Store:** `~/nanocodec-data/nn-data/vN/` (durable, retention.toml
  `nn-data`, capped at 50 GB). A version is never edited. Source patches
  are kept once per clip in `vN/patches/`.

## Making a version

```sh
cd eval
python3 -m nceval.nndata plan --codecs hevc --seed nn-v0 --out ../nn-jobs/v0-hevc.json
# on a rented box (named pool), detached so a local session kill cannot stop it:
NC_REMOTE_POOL=nnhevc nc-remote run --clip ... --fetch remote-out/RUN -- \
  'cargo build -q --profile gate -p nanocodec-cli && cd eval && \
   python3 -m nceval.nndata run --jobs ../nn-jobs/v0-hevc.json --binary ../target/gate/nanocodec --out ../remote-out/RUN --workers 90'
python3 -m nceval.nndata retry --jobs ... --out ../nn-jobs/qpmid.json ../remote-out/RUN   # qp-low over half the source rate
python3 -m nceval.nndata release --run ../remote-out/RUN [--run ...] --version v0
python3 -m nceval.nndata card ~/nanocodec-data/nn-data/v0 --version v0 --limitations L.json
python3 -m nceval.nndata compare SHARD_A SHARD_B   # determinism, timing noise, label shift
```

- **Interrupted runs resume:** `run` skips the jobs its output already
  holds.
- **Run local Python inside a memory scope:** `systemd-run --user --scope
  -p MemoryMax=8G nice -n 10 ...`. A session was killed by oomd on
  2026-11-22.

## Findings so far (2026-11-22)

- **AV1 key-frame ranking leak.** `scratch.key_luma_ranking` survived an
  undone node trial. The dump's tool trials changed the stream through it.
  Fixed in d75dfebe0: the undo drops it.
- **Rate rule hits low QPs.** A 30-frame excerpt's own rate is dominated
  by its one key frame. The rule is therefore applied to the long-run rate:
  one key per 10 s, from `--layer-md5` frame sizes. Even so, HEVC QP 27
  and AV1 qindex 120 exceed half the source's rate on many pool sources.
  `retry` codes those jobs at the `qp-mid` quantizer instead.
- **AV2 slow: open.** With the dump on, the stream differs from the plain
  encode. Switching off the full candidate search (`NNLEAK_NO_FULL` in a
  diagnostic build) restores identity. Switching off the superblock pricing,
  the trial-input recording or the extras does not. So AV2 keeps some state
  outside its node-trial undo when candidates are coded unbounded or past a
  skip exit. HEVC, AV1, VVC and VP9 are exact at medium and slow.
  `label_dump_cli` skips AV2 slow until this is fixed.
- **Format 6: trial summaries and search positions.** Per candidate slot,
  `node/` has `nonzero`, `tx_blocks` and `max_tx`
  (`CodecBackend::node_trial_summary`; HEVC, VVC and AV1) and
  `cand_positions`, the motion search's measured positions, a second work
  counter beside `cand_work`. `sb/tool_positions` and `leaf/positions` are
  also new. AV2 and VP9 summaries wait for their node-trial rewrite.
- **Named nc-remote pools did not boot.** The cause was the ssh
  ControlPath length; fixed in d6da549e9.
