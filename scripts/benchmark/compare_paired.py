#!/usr/bin/env python3
"""Compare two or more paired_benchmark CSV outputs side by side."""

import argparse
import csv
import statistics as st
import sys


def load_csv(path: str):
    with open(path, newline="", encoding="utf-8") as f:
        rows = list(csv.reader(f))[1:]
    data = {}
    for scenario, seed, h_str, flags in rows:
        h = float(h_str) if h_str != "" else None
        data[(scenario, int(seed))] = (h, flags)
    return data


def summarize(xs, scenario: str):
    hs = [h for h, _ in xs if h is not None]
    flagged = sum(bool(fl) for _, fl in xs)
    below = [sum(h < p for h in hs) for p in (20, 30, 40, 50, 60, 70)]
    median_h = round(st.median(hs), 2) if hs else ""
    median_iou = ""
    if scenario in ("mixed", "mixeduniform", "mixedstraight"):
        truth = set(range(1620, 1980))
        ious = []
        for _, fl in xs:
            pred = set()
            for item in fl.split("|"):
                if item:
                    span = item.split(":")[1]
                    start, end = map(int, span.split("-"))
                    pred.update(range(start, end))
            union = pred | truth
            ious.append(len(pred & truth) / len(union) if union else 0.0)
        median_iou = round(st.median(ious), 3)
    return [len(xs), len(hs), flagged, *below, median_h, median_iou]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "inputs",
        nargs="+",
        metavar="LABEL=PATH",
        help="CSV inputs in LABEL=PATH format (at least 1).",
    )
    parser.add_argument("--out", help="Optional output CSV path.")
    args = parser.parse_args()

    datasets = []
    for spec in args.inputs:
        if "=" not in spec:
            parser.error(f"Expected LABEL=PATH, got {spec!r}")
        label, path = spec.split("=", 1)
        datasets.append((label, load_csv(path)))

    ref_keys = list(datasets[0][1].keys())
    for label, data in datasets[1:]:
        if list(data.keys()) != ref_keys:
            sys.exit(
                f"Key mismatch for {label!r}: expected {len(ref_keys)} rows matching {datasets[0][0]!r}, "
                f"got {len(data)}"
            )

    scenarios = list(dict.fromkeys(s for s, _ in ref_keys))
    header = [
        "scenario",
        "version",
        "n",
        "scored",
        "flags",
        "below20",
        "below30",
        "below40",
        "below50",
        "below60",
        "below70",
        "median_H",
        "median_IoU",
    ]
    rows = []
    for scenario in scenarios:
        for label, data in datasets:
            xs = [x for (s, _), x in data.items() if s == scenario]
            rows.append([scenario, label, *summarize(xs, scenario)])

    if args.out:
        with open(args.out, "w", newline="", encoding="utf-8") as f:
            writer = csv.writer(f)
            writer.writerow(header)
            writer.writerows(rows)

    widths = [
        max(len(str(header[i])), *(len(str(r[i])) for r in rows))
        for i in range(len(header))
    ]
    print("  ".join(str(header[i]).ljust(widths[i]) for i in range(len(header))))
    for row in rows:
        print("  ".join(str(row[i]).ljust(widths[i]) for i in range(len(row))))


if __name__ == "__main__":
    main()
