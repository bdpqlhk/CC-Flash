#!/usr/bin/env python3
"""Smoke-test approved window capture and H.264 encoding through the worker."""

from __future__ import annotations

import argparse
import json
import queue
import subprocess
import threading
import time
from pathlib import Path


def read_events(stream, events: "queue.Queue[dict]") -> None:
    for line in stream:
        try:
            events.put(json.loads(line))
        except json.JSONDecodeError:
            continue


def wait_event(events: "queue.Queue[dict]", kinds: set[str], timeout: float) -> dict:
    deadline = time.monotonic() + timeout
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError(f"timed out waiting for {sorted(kinds)}")
        event = events.get(timeout=remaining)
        if event.get("type") in kinds:
            return event


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="src-tauri/target/debug/CC-Flash")
    parser.add_argument("--label", default="")
    parser.add_argument("--target", default="")
    parser.add_argument("--timeout", type=float, default=10)
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    if not binary.is_file():
        raise SystemExit(f"binary not found: {binary}")

    process = subprocess.Popen(
        [str(binary), "--share-host"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        bufsize=1,
    )
    events: "queue.Queue[dict]" = queue.Queue()
    assert process.stdin and process.stdout
    threading.Thread(target=read_events, args=(process.stdout, events), daemon=True).start()
    session_id = "sh_window_capture_smoke"
    try:
        process.stdin.write(
            json.dumps(
                {
                    "v": 5,
                    "type": "prepare-session",
                    "sessionId": session_id,
                    "source": "window",
                    "sourceLabel": args.label,
                }
            )
            + "\n"
        )
        process.stdin.flush()
        wait_event(events, {"capabilities"}, 3)
        process.stdin.write(
            json.dumps(
                {
                    "v": 5,
                    "type": "start-capture",
                    "sessionId": session_id,
                    "source": "window",
                    "sourceLabel": args.label,
                    "sourceTarget": args.target or None,
                }
            )
            + "\n"
        )
        process.stdin.flush()
        first = wait_event(events, {"first-frame"}, args.timeout)
        stats = wait_event(events, {"encode-stats"}, args.timeout)
        assert first["width"] > 0 and first["height"] > 0
        assert stats["frames"] > 0 and stats["bytes"] > 0
        assert stats["width"] % 2 == 0 and stats["height"] % 2 == 0
        print(
            "window capture smoke passed:",
            f"first={first['width']}x{first['height']}",
            f"encoded={stats['frames']} frames/{stats['bytes']} bytes",
        )
    finally:
        process.stdin.write(
            json.dumps({"v": 5, "type": "stop", "sessionId": session_id}) + "\n"
        )
        process.stdin.flush()
        try:
            process.wait(timeout=3)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


if __name__ == "__main__":
    main()
