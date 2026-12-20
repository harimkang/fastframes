#!/usr/bin/env python3
"""Renders the benchmark scenes with fastframes and with HyperFrames, run by
run and interleaved, and prints a Markdown table.

Usage:
    bench/run.sh target/release/fastframes        # once: creates bench/assets
    python3 bench/compare-hyperframes.py target/release/fastframes \
        /path/to/node_modules/.bin/hyperframes [runs]

For every run it records the wall time and two memory peaks, sampled from
`ps` every 30 ms: the summed resident memory of the tool's whole process
tree, and the same sum without the FFmpeg processes. Summing the tree is
what makes the tools comparable: HyperFrames draws in headless Chrome
processes that it starts as children.

HyperFrames loads GSAP from a CDN, so it needs network access. Render each
project once before measuring: the first render downloads its headless
Chrome.
"""

import os
import shutil
import statistics
import subprocess
import sys
import time

SCENES = [
    ("shapes-9x16-5s", 150),
    ("kinetic-16x9-4s", 120),
    ("video-korean-9x16-6s", 180),
]
ASSET_FILES = ["Pretendard-Bold.otf", "Pretendard-Regular.otf", "clip.mp4"]


def tree_rss(root):
    """Returns (all, without FFmpeg) resident kilobytes of `root`'s tree."""
    out = subprocess.run(
        ["ps", "-axo", "pid=,ppid=,rss=,comm="], capture_output=True, text=True
    ).stdout
    children, info = {}, {}
    for line in out.splitlines():
        parts = line.split(None, 3)
        if len(parts) < 4:
            continue
        pid, ppid, rss = int(parts[0]), int(parts[1]), int(parts[2])
        children.setdefault(ppid, []).append(pid)
        info[pid] = (rss, os.path.basename(parts[3]))
    seen, stack = set(), [root]
    while stack:
        pid = stack.pop()
        if pid not in seen:
            seen.add(pid)
            stack.extend(children.get(pid, []))
    total = sum(info[p][0] for p in seen if p in info)
    own = sum(info[p][0] for p in seen if p in info and "ffmpeg" not in info[p][1])
    return total, own


def run(cmd, cwd):
    env = dict(os.environ, DO_NOT_TRACK="1")
    start = time.time()
    proc = subprocess.Popen(
        cmd, cwd=cwd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
    )
    peak_total = peak_own = 0
    while proc.poll() is None:
        total, own = tree_rss(proc.pid)
        peak_total, peak_own = max(peak_total, total), max(peak_own, own)
        time.sleep(0.03)
    if proc.returncode != 0:
        sys.exit(f"{cmd[0]} exited with {proc.returncode}")
    return time.time() - start, peak_total / 1024, peak_own / 1024


def main():
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    fastframes = os.path.abspath(sys.argv[1])
    hyperframes = os.path.abspath(sys.argv[2])
    runs = int(sys.argv[3]) if len(sys.argv) > 3 else 5
    bench = os.path.dirname(os.path.abspath(__file__))
    assets = os.path.join(bench, "assets")
    work = os.path.join(assets, "work")
    if not os.path.exists(os.path.join(assets, "clip.mp4")):
        sys.exit("bench/assets is missing: run bench/run.sh once first")
    os.makedirs(work, exist_ok=True)
    for scene, _ in SCENES:
        target = os.path.join(bench, "hyperframes", scene, "assets")
        os.makedirs(target, exist_ok=True)
        for name in ASSET_FILES:
            shutil.copy(os.path.join(assets, name), os.path.join(target, name))

    results = {}
    for scene, _ in SCENES:
        commands = [
            (
                "fastframes",
                [fastframes, "render", scene + ".ff.json", "-o", "work/cmp-ff.mp4",
                 "--force", "--crf", "20"],
                assets,
            ),
            (
                "HyperFrames",
                [hyperframes, "render", os.path.join(bench, "hyperframes", scene),
                 "-o", os.path.join(work, "cmp-hf.mp4"), "--crf", "20", "--fps", "30",
                 "--quiet"],
                bench,
            ),
        ]
        for i in range(runs):
            for tool, cmd, cwd in commands:
                wall, total, own = run(cmd, cwd)
                results.setdefault((scene, tool), []).append((wall, total, own))
                print(f"  {scene} {tool} run {i + 1}: {wall:.2f} s, "
                      f"{total:.0f} MB, {own:.0f} MB", file=sys.stderr)

    print("| scene | tool | wall median (s) | wall min (s) | fps (median) "
          "| peak memory, process tree (MB) | peak memory without FFmpeg (MB) |")
    print("| --- | --- | ---: | ---: | ---: | ---: | ---: |")
    frames = dict(SCENES)
    for (scene, tool), rows in results.items():
        wall = statistics.median(r[0] for r in rows)
        print(f"| {scene} | {tool} | {wall:.2f} | {min(r[0] for r in rows):.2f} "
              f"| {frames[scene] / wall:.0f} "
              f"| {statistics.median(r[1] for r in rows):.0f} "
              f"| {statistics.median(r[2] for r in rows):.0f} |")


if __name__ == "__main__":
    main()
