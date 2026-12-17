"""Run the isolated Rust kernels or verify and summarize their JSONL output."""

import hashlib
import itertools
import json
import os
import statistics
import subprocess
import sys
from pathlib import Path

if not __debug__:
    raise RuntimeError("assertions required")
fields = [
    "input_kib",
    "input_peak_kib",
    "build_ns",
    "resident_kib",
    "build_peak_kib",
    "first_ns",
    "first_peak_kib",
    "repeat_ns",
    "repeat_peak_kib",
]
cases = list(
    itertools.product(
        (250000, 2500000), ("directed", "undirected"), ("ordered", "shuffled")
    )
)


def schedule():
    for rep in range(4):
        for i in range(len(cases)):
            case = cases[(i + rep * 3) % len(cases)]
            for pos, backend in enumerate(
                ("graph", "csr") if rep % 2 == 0 else ("csr", "graph")
            ):
                yield rep, *case, pos, backend


def generate(path):
    binary = Path(path).resolve()
    digest = hashlib.sha256(binary.read_bytes()).hexdigest()
    (cpu,) = os.sched_getaffinity(0)
    for rep, n, direction, order, pos, backend in schedule():
        assert hashlib.sha256(binary.read_bytes()).hexdigest() == digest
        args = [backend, str(n), direction, order]
        row = subprocess.check_output([binary, *args], text=True).split()
        assert row[:4] == args
        result: dict[str, object] = dict(zip(fields, map(int, row[4:]), strict=True))
        result.update(
            rep=rep,
            n=n,
            direction=direction,
            order=order,
            pos=pos,
            backend=backend,
            cpu=cpu,
            sha256=digest,
        )
        print(json.dumps(result), flush=True)


def summarize(path):
    rows = [json.loads(line) for line in Path(path).read_text().splitlines()]
    assert len({(r["sha256"], r["cpu"]) for r in rows}) == 1
    for r, case in zip(rows, schedule(), strict=True):
        assert (
            tuple(r[k] for k in ("rep", "n", "direction", "order", "pos", "backend"))
            == case
        )
        assert all(r[k] > 0 for k in fields)
        assert (
            r["input_kib"]
            <= r["input_peak_kib"]
            <= r["build_peak_kib"]
            <= r["first_peak_kib"]
            <= r["repeat_peak_kib"]
        )
        assert r["resident_kib"] <= r["build_peak_kib"]
        r["total_ns"] = r["build_ns"] + r["first_ns"]
    print(
        "nodes direction order backend build_ms first_ms total_ms repeat_ms resident_MiB build_peak_MiB first_peak_MiB"
    )
    for n, direction, order in cases:
        for backend in ("graph", "csr"):
            group = [
                r
                for r in rows
                if (r["n"], r["direction"], r["order"], r["backend"])
                == (n, direction, order, backend)
            ]
            assert len(group) == 4

            def value(group, k):
                return round(
                    statistics.median(r[k] for r in group)
                    / (1e6 if k.endswith("_ns") else 1024),
                    2,
                )

            print(
                n,
                direction,
                order,
                backend,
                *(
                    value(group, k)
                    for k in (
                        "build_ns",
                        "first_ns",
                        "total_ns",
                        "repeat_ns",
                        "resident_kib",
                        "build_peak_kib",
                        "first_peak_kib",
                    )
                ),
            )


if __name__ == "__main__":
    if sys.argv[1] == "run":
        generate(sys.argv[2])
    elif sys.argv[1] == "summary":
        summarize(sys.argv[2])
    else:
        raise SystemExit("expected run BINARY or summary JSONL")
