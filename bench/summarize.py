"""Turns the raw files of bench/results/raw into a table: for each service, variant, workload and
mode, the median over the runs of requests per second and of the latency percentiles, the lowest
and highest requests per second, the errors, and the peak memory and mean CPU of the container.

Usage: python3 bench/summarize.py [raw directory]
"""

import csv
import glob
import math
import os
import re
import statistics
import sys
from collections import defaultdict

RAW = sys.argv[1] if len(sys.argv) > 1 else os.path.join(os.path.dirname(os.path.abspath(__file__)), "results", "raw")
DURATION = float(os.environ.get("DURATION", "30"))


def percentile(sorted_values, fraction):
    """The value below which `fraction` of the values lie (nearest rank)."""
    if not sorted_values:
        return float("nan")
    index = math.ceil(fraction * len(sorted_values)) - 1
    return sorted_values[min(len(sorted_values) - 1, max(0, index))]


def read_run(prefix):
    """All requests of one run: the response times (ms) and how many answers were not 2xx."""
    times, bad = [], 0
    for path in sorted(glob.glob(prefix + ".part*.csv")):
        with open(path, newline="") as f:
            for row in csv.DictReader(f):
                times.append(float(row["response-time"]) * 1000.0)
                if not row["status-code"].startswith("2"):
                    bad += 1
    times.sort()
    return times, bad


def read_stats(path):
    """Peak memory (MiB) and mean CPU (percent of one core) from the docker stats samples."""
    memory, cpu = [], []
    if not os.path.exists(path):
        return float("nan"), float("nan")
    for line in open(path):
        match = re.match(r"([\d.]+)%\s+([\d.]+)(KiB|MiB|GiB)", line)
        if not match:
            continue
        cpu.append(float(match.group(1)))
        scale = {"KiB": 1 / 1024, "MiB": 1, "GiB": 1024}[match.group(3)]
        memory.append(float(match.group(2)) * scale)
    if not memory:
        return float("nan"), float("nan")
    return max(memory), statistics.mean(cpu)


groups = defaultdict(list)
for path in glob.glob(os.path.join(RAW, "*.part*.csv")):
    name = os.path.basename(path)
    match = re.match(r"(.+)-(\d+)\.part\d+\.csv$", name)
    if not match:
        continue
    head, number = match.group(1), int(match.group(2))
    service, variant, workload, mode = head.split("-", 3)
    groups[(service, variant, workload, mode)].append(number)

rows = []
for (service, variant, workload, mode), numbers in sorted(groups.items()):
    runs = []
    for number in sorted(set(numbers)):
        prefix = os.path.join(RAW, f"{service}-{variant}-{workload}-{mode}-{number}")
        times, bad = read_run(prefix)
        peak, cpu = read_stats(prefix + ".stats")
        runs.append(
            {
                "rps": len(times) / DURATION,
                "p50": percentile(times, 0.50),
                "p95": percentile(times, 0.95),
                "p99": percentile(times, 0.99),
                "bad": bad,
                "mem": peak,
                "cpu": cpu,
            }
        )
    median = lambda key: statistics.median(r[key] for r in runs)
    rows.append(
        (
            service, variant, workload, mode, len(runs),
            median("rps"), min(r["rps"] for r in runs), max(r["rps"] for r in runs),
            median("p50"), median("p95"), median("p99"),
            sum(r["bad"] for r in runs), median("mem"), median("cpu"),
        )
    )

print("| service | variant | workload | mode | runs | req/s (median) | req/s (min-max) | p50 ms | p95 ms | p99 ms | not 2xx | peak MiB | CPU % |")
print("|---|---|---|---|---|---|---|---|---|---|---|---|---|")
for s, v, w, m, n, rps, lo, hi, p50, p95, p99, bad, mem, cpu in rows:
    print(f"| {s} | {v} | {w} | {m} | {n} | {rps:.0f} | {lo:.0f}-{hi:.0f} | {p50:.2f} | {p95:.2f} | {p99:.2f} | {bad} | {mem:.0f} | {cpu:.0f} |")
