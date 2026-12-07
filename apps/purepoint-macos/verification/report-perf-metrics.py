#!/usr/bin/env python3
"""Print the macOS perf UI tests' numbers as `PERF` lines (PERF-MEASURE-2).

Reads the `XCTOSSignpostMetric` and launch measurements from the test result bundle
(`xcresulttool get test-results metrics`) and repeats the app-measured `PERF` lines the
tests printed into the raw Xcode log, so the point guard can read every number with
`gh run view --log`. Also writes them to the job summary when GitHub provides one.

Usage: report-perf-metrics.py <tests.xcresult> [xcode.log]
       report-perf-metrics.py --self-test
"""
import json
import math
import os
from pathlib import Path
import subprocess
import sys


def percentile(values, fraction):
    """Nearest-rank percentile, as the UI tests compute it."""
    ordered = sorted(values)
    rank = max(1, math.ceil(fraction * len(ordered)))
    return ordered[min(rank, len(ordered)) - 1]


def metric_lines(tests):
    """`PERF xctest …` lines for every measured metric of the perf UI tests."""
    lines = []
    for test in tests:
        identifier = test.get("testIdentifier", "")
        if "PerfUITests" not in identifier:
            continue
        name = identifier.split("/")[-1].removesuffix("()")
        for run in test.get("testRuns", []):
            for metric in run.get("metrics", []):
                values = metric.get("measurements") or []
                if not values:
                    continue
                unit = metric.get("unitOfMeasurement", "")
                scale, unit = (1000.0, "ms") if unit == "s" else (1.0, unit)
                scaled = [value * scale for value in values]
                lines.append(
                    f"PERF xctest {name} {metric.get('displayName', metric.get('identifier', '?'))}"
                    f" n={len(scaled)} p50={percentile(scaled, 0.5):.1f}{unit}"
                    f" p95={percentile(scaled, 0.95):.1f}{unit} max={max(scaled):.1f}{unit}")
    return lines


def app_lines(log_text):
    """The app-measured lines the perf UI tests printed."""
    return [line.strip() for line in log_text.splitlines() if line.strip().startswith("PERF ")]


def read_metrics(result):
    output = subprocess.run(
        ["xcrun", "xcresulttool", "get", "test-results", "metrics", "--path", str(result), "--compact"],
        check=True, capture_output=True, text=True).stdout
    return json.loads(output)


def self_test():
    sample = [
        {"testIdentifier": "PerfUITests/testWorkspaceSwitchPerf()", "testRuns": [{"metrics": [
            {"displayName": "Duration (nav.switch)", "unitOfMeasurement": "s",
             "measurements": [0.010, 0.020, 0.030, 0.040, 0.050, 0.060, 0.070, 0.080, 0.090, 0.100]},
            {"displayName": "Empty", "unitOfMeasurement": "s", "measurements": []},
        ]}]},
        {"testIdentifier": "OtherTests/testSomething()", "testRuns": [{"metrics": [
            {"displayName": "Clock", "unitOfMeasurement": "s", "measurements": [1.0]}]}]},
    ]
    lines = metric_lines(sample)
    expected = ("PERF xctest testWorkspaceSwitchPerf Duration (nav.switch) n=10"
                " p50=50.0ms p95=100.0ms max=100.0ms")
    assert lines == [expected], lines
    assert app_lines("noise\nPERF nav.switch n=1 p50=1.0ms\n  PERF x\nnot PERF\n") == [
        "PERF nav.switch n=1 p50=1.0ms", "PERF x"]
    assert percentile([3, 1, 2], 0.5) == 2 and percentile([5], 0.95) == 5
    print("report-perf-metrics self-test passed")


def main(arguments):
    if arguments == ["--self-test"]:
        self_test()
        return 0
    if not arguments:
        print(__doc__, file=sys.stderr)
        return 2
    result = Path(arguments[0])
    lines = []
    if result.exists():
        try:
            lines += metric_lines(read_metrics(result))
        except subprocess.CalledProcessError as error:
            print(f"PERF xctest metrics unavailable: {error}\n{error.stderr}", file=sys.stderr)
        except json.JSONDecodeError as error:
            print(f"PERF xctest metrics unavailable: {error}", file=sys.stderr)
    else:
        print(f"PERF xctest metrics unavailable: no result bundle at {result}", file=sys.stderr)
    if len(arguments) > 1 and Path(arguments[1]).exists():
        lines += app_lines(Path(arguments[1]).read_text(errors="replace"))
    for line in lines:
        print(line)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary and lines:
        with open(summary, "a") as handle:
            handle.write("### macOS perf (PERF-MEASURE-2)\n\n```\n" + "\n".join(lines) + "\n```\n")
    if not any(line.startswith("PERF xctest") for line in lines):
        print("No perf UI test metrics were recorded", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
