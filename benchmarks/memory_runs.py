"""Run with taskset -c 6 python benchmarks/memory_runs.py OLD NEW."""

import hashlib
import json
import os
import statistics
import subprocess
import sys
from pathlib import Path

if not __debug__:
    raise RuntimeError("assertions required")
cpus = sorted(os.sched_getaffinity(0))
assert len(cpus) == 1
old, new = sys.argv[1:]
paths = {"list": new, "old": old, "cache": new, "rows": new}
digests = {p: hashlib.sha256(Path(p).read_bytes()).hexdigest() for p in (old, new)}
assert digests[old] != digests[new]
probe = Path(__file__).with_name("memory_probe.py")
samples = []
arms = list(paths)
for round_id in range(8):
    offset = round_id % len(arms)
    for arm in arms[offset:] + arms[:offset]:
        path = paths[arm]
        mode = "cache" if arm == "old" else arm
        obs = json.loads(
            subprocess.check_output([sys.executable, str(probe), path, mode])
        )
        assert obs["arm"] == mode and obs["sha256"] == digests[path]
        assert (
            0 < obs["base_kib"] <= obs["build_kib"] <= obs["query_kib"]
            and obs["build_ms"] > 0
        )
        assert (obs["estimated_bytes"] == 0) == (arm == "list")
        samples.append({**obs, "arm": arm, "round": round_id})
assert len({s["version"] for s in samples}) == 1
medians = {}
for arm in arms:
    group = [s for s in samples if s["arm"] == arm]
    assert len(group) == 8
    medians[arm] = {
        k: statistics.median(s[k] for s in group)
        for k in ("base_kib", "build_kib", "query_kib", "build_ms", "estimated_bytes")
    }
print(json.dumps({"cpu": cpus[0], "medians": medians, "samples": samples}, indent=2))
