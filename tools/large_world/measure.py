"""Flies over a world of make_world.py and says where the time of a frame goes.

    python tools/large_world/measure.py <large_world program> <project folder> <name>
           [--route city|cross|jump|still] [--speed 50] [--seconds 12] [--frames 200] [--port 15790] [--plain] [-- cvar=value ...]

The game runs by itself (`--bench`, games/large_world/src/bench.rs); its profiler is read over
the control port while it flies. Reading the times of the graphics card costs a millisecond or
two of every frame: with --plain the profiler is off, and the frames are those of who plays.
Everything goes in `<project folder>/../bench/<name>.*`.
"""
import argparse
import json
import re
import statistics
import subprocess
import time
import urllib.request
from pathlib import Path


def call(port, method, params=None, timeout=20):
    body = json.dumps(dict(jsonrpc="2.0", id=1, method=method, params=params)).encode()
    request = urllib.request.Request(f"http://127.0.0.1:{port}", body, {"Content-Type": "application/json"})
    with urllib.request.urlopen(request, timeout=timeout) as reply:
        answer = json.load(reply)
    if "error" in answer:
        raise RuntimeError(f"{method}: {answer['error']}")
    return answer["result"]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("game", type=Path)
    parser.add_argument("project", type=Path)
    parser.add_argument("name")
    parser.add_argument("--route", default="city")
    parser.add_argument("--speed", type=float, default=50)
    parser.add_argument("--seconds", type=float, default=12)
    parser.add_argument("--frames", type=int, default=200)
    parser.add_argument("--port", type=int, default=15790)
    parser.add_argument("--plain", action="store_true")
    parser.add_argument("cvars", nargs="*")
    options = parser.parse_args()
    out = options.project.parent / "bench"
    out.mkdir(exist_ok=True)
    log = out / f"{options.name}.log"
    args = [options.game, "--oxide-project", options.project, "--oxide-brp-port", options.port, "--bench", options.seconds, "--route", options.route,
            "--speed", options.speed, "--out", out / f"{options.name}.json"]
    if not options.plain:
        args.append("--oxide-profiler")
    with open(log, "w", encoding="utf-8") as file:
        game = subprocess.Popen([str(arg) for arg in args], stdout=file, stderr=subprocess.STDOUT)
    text = lambda: re.sub(r"\x1b\[[0-9;]*m", "", log.read_text(encoding="utf-8", errors="replace"))
    capture = None
    try:
        begun = time.time()
        for cvar in options.cvars:
            name, value = cvar.split("=", 1)
            while time.time() - begun < 30:
                try:
                    call(options.port, "oxide.cvar.set", dict(name=name, value=value))
                    break
                except OSError:
                    time.sleep(0.2)
        while "bench: ready" not in text() and game.poll() is None and time.time() - begun < 130:
            time.sleep(0.2)
        time.sleep(2)
        if game.poll() is None and not options.plain:
            call(options.port, "oxide.profiler.capture", dict(frames=options.frames))
            while game.poll() is None:
                time.sleep(0.4)
                state = call(options.port, "oxide.profiler.capture_result")
                if len(state["frames"]) >= options.frames:
                    capture = state
                    break
            memory = call(options.port, "oxide.profiler.snapshot")
            (out / f"{options.name}.snapshot.json").write_text(json.dumps(memory, indent=1))
        game.wait(timeout=options.seconds + 40)
    except (OSError, RuntimeError, subprocess.TimeoutExpired) as error:
        print(f"measure: {error}")
    finally:
        if game.poll() is None:
            game.kill()
    for line in text().splitlines():
        if re.search(r"ERROR|panicked|BENCH|bench:|large world", line):
            print(line[:900])
    if capture:
        (out / f"{options.name}.capture.json").write_text(json.dumps(capture))
        report(capture)


def report(capture):
    frames = capture["frames"]
    sample = lambda key: [frame["sample"][key] for frame in frames]
    at = lambda values, part: sorted(values)[int((len(values) - 1) * part)]
    for key in ("frame_ms", "game_ms", "render_ms", "gpu_ms"):
        values = sample(key)
        print(f"{key:10} mean {statistics.mean(values):7.2f}  p50 {at(values, .5):7.2f}  p95 {at(values, .95):7.2f}  max {max(values):7.2f}")
    for what in ("cpu", "gpu"):
        columns = []
        for index, name in enumerate(capture[f"{what}_columns"]):
            values = [frame[what][index] for frame in frames if index < len(frame[what]) and frame[what][index] is not None]
            values = [value for value in values if value == value]
            if values:
                columns.append((sum(values) / len(frames), max(values), name))
        columns.sort(reverse=True)
        print(f"-- {what}")
        for mean, most, name in columns[:16]:
            print(f"  {mean:7.2f}  max {most:7.2f}  {name}")


if __name__ == "__main__":
    main()
