# Paired Synthetic Detector Benchmark

Reproducible synthetic harness for comparing detector revisions across 27 scenarios of single-device inputs (`default_detectors_with_config` + `evidence::overall_confidence`).

> Note: these are synthetic stress-test inputs without real human telemetry. They are intended for regression checking and relative comparison across revisions — not for setting production thresholds or estimating real-world accuracy.

## Running

Generate CSV for the current revision (seeds `1..=30`):

```bash
cargo run --locked --release -p timetracker-backend --example paired_benchmark > new.csv
```

Run unseen seeds (`1001..=1030`) to check for overfitting:

```bash
cargo run --locked --release -p timetracker-backend --example paired_benchmark -- --seed-offset 1000 --seeds 30 > new_unseen.csv
```

Experiment with aggregation strategies and noise floor without editing code:

```bash
cargo run --locked --release -p timetracker-backend --example paired_benchmark -- \
  --strategy weighted --secondary-weight 0.4 --noise-floor 0.18 > weighted.csv
```

## Comparing revisions

Compare 2 or more CSV outputs side by side (optionally writing `summary.csv`):

```bash
python3 scripts/benchmark/compare_paired.py \
  main=main.csv \
  e1a724c=pr.csv \
  new=new.csv \
  --out summary.csv
```

Columns reported per scenario and version:
- `n`, `scored`: total seeds and seeds where detectors produced a verdict (`H != None`).
- `flags`: count of seeds emitting at least one flag.
- `below20..below70`: count of scored seeds with `H < N%`.
- `median_H`: median human confidence (%).
- `median_IoU`: median interval IoU vs `[1620, 1980)` for `mixed`, `mixeduniform`, and `mixedstraight`.
