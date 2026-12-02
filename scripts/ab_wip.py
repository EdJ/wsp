#!/usr/bin/env python3
"""A/B of `wsp wip --json`: through the API against WSP_READ=files (wsp-746).

usage: ab_wip.py [WSP_BINARY] [N]   (default target/release/wsp, 20)

Alternates the two paths N times, with WSP_NO_CALLS=1 so the fleet's call log
is untouched; wall by the clock, CPU as user+sys of the child by wait4. Prints
the load and each path's p50, and exits 1 if the API path's wall p50 is not
under 100 ms or its CPU p50 not under 0.1 s (docs/state-core.md section 7).
"""
import os
import statistics
import sys
import time

binary = os.path.abspath(sys.argv[1] if len(sys.argv) > 1 else "target/release/wsp")
n = int(sys.argv[2]) if len(sys.argv) > 2 else 20
if n < 15:
    sys.exit("n must be at least 15")


def run(extra):
    env = dict(os.environ, WSP_NO_CALLS="1", **extra)
    start = time.time()
    pid = os.posix_spawn(
        binary,
        [binary, "wip", "--json"],
        env,
        file_actions=[(os.POSIX_SPAWN_OPEN, 1, "/dev/null", os.O_WRONLY, 0)],
    )
    _, status, usage = os.wait4(pid, 0)
    if status != 0:
        sys.exit(f"wsp wip --json {extra or 'through the API'} exited {status}")
    return (time.time() - start) * 1000, usage.ru_utime + usage.ru_stime


print("load", open("/proc/loadavg").read().split()[:3], "n", n)
runs = {"api": [], "files": []}
for _ in range(n):
    runs["api"].append(run({}))
    runs["files"].append(run({"WSP_READ": "files"}))
p50 = {}
for path, rows in runs.items():
    p50[path] = (statistics.median(r[0] for r in rows), statistics.median(r[1] for r in rows))
    print(f"{path}: wall p50 {p50[path][0]:.0f} ms, cpu p50 {p50[path][1]:.3f} s")
wall, cpu = p50["api"]
if wall >= 100 or cpu >= 0.1:
    sys.exit(f"api path is over the line: {wall:.0f} ms (< 100), {cpu:.3f} s (< 0.1)")
