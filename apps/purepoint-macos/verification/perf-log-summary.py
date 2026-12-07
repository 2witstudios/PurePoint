#!/usr/bin/env python3
"""Real-use p50/p95 per interval from the Mac app's perf log (PERF-MEASURE-2).

The app appends one JSON object per interval to ~/.pu/perf/macos.jsonl (rotated into
macos.jsonl.1). This reads both, read-only, and prints one `PERF` line per interval name.

Usage: perf-log-summary.py [--log PATH] [--build TEXT] [--config Debug|Release]
                           [--since ISO8601] [--min-projects N]
       perf-log-summary.py --self-test
"""
import argparse
import json
import math
from pathlib import Path
import sys
import tempfile


def percentile(values, fraction):
    """Nearest-rank percentile, as the CI report computes it."""
    ordered = sorted(values)
    rank = max(1, math.ceil(fraction * len(ordered)))
    return ordered[min(rank, len(ordered)) - 1]


def read_records(log):
    """Records from the rotated file then the current one, oldest first. Torn lines are skipped."""
    records = []
    for path in (Path(str(log) + ".1"), Path(log)):
        if not path.exists():
            continue
        for line in path.read_text(errors="replace").splitlines():
            try:
                records.append(json.loads(line))
            except json.JSONDecodeError:
                continue
    return records


def summarize(records, build=None, config=None, since=None, min_projects=0):
    selected = [
        record for record in records
        if (build is None or build in record.get("build", ""))
        and (config is None or record.get("config") == config)
        and (since is None or record.get("ts", "") >= since)
        and record.get("projects", 0) >= min_projects
    ]
    by_name = {}
    for record in selected:
        by_name.setdefault(record["name"], []).append(record)
    lines = []
    for name in sorted(by_name):
        group = by_name[name]
        values = [record["ms"] for record in group]
        last = group[-1]
        lines.append(
            f"PERF {name} n={len(values)} p50={percentile(values, 0.5):.1f}ms p95={percentile(values, 0.95):.1f}ms"
            f" max={max(values):.1f}ms (last: projects={last.get('projects')} rows={last.get('sidebarRows')}"
            f" live={last.get('liveAgents')} streaming={last.get('streamingAgents')} {last.get('config')}"
            f" {last.get('build')})")
    return lines


def self_test():
    with tempfile.TemporaryDirectory() as folder:
        log = Path(folder) / "macos.jsonl"
        def record(name, ms, config="Debug", projects=15):
            return json.dumps({"ts": "2026-12-06T10:00:00.000Z", "name": name, "ms": ms, "build": "0.2.0 (200)",
                               "config": config, "projects": projects, "sidebarRows": 100, "liveAgents": 5,
                               "streamingAgents": 2})
        Path(str(log) + ".1").write_text(record("nav.switch", 10) + "\n")
        log.write_text("\n".join([record("nav.switch", 30), record("nav.switch", 20), "{torn",
                                  record("nav.switch", 99, config="Release"),
                                  record("launch.sidebar", 400, projects=1)]) + "\n")
        lines = summarize(read_records(log), config="Debug", min_projects=10)
        assert len(lines) == 1, lines
        assert lines[0].startswith("PERF nav.switch n=3 p50=20.0ms p95=30.0ms max=30.0ms"), lines
    print("perf-log-summary self-test passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--log", default=str(Path.home() / ".pu/perf/macos.jsonl"))
    parser.add_argument("--build", help="keep records whose build contains this text")
    parser.add_argument("--config", choices=["Debug", "Release"])
    parser.add_argument("--since", help="keep records at or after this ISO 8601 UTC time")
    parser.add_argument("--min-projects", type=int, default=0, help="keep records at this load or more")
    parser.add_argument("--self-test", action="store_true")
    arguments = parser.parse_args()
    if arguments.self_test:
        self_test()
        return 0
    lines = summarize(read_records(arguments.log), arguments.build, arguments.config, arguments.since,
                      arguments.min_projects)
    if not lines:
        print(f"No perf records in {arguments.log}", file=sys.stderr)
        return 1
    print("\n".join(lines))
    return 0


if __name__ == "__main__":
    sys.exit(main())
