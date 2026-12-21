#!/usr/bin/env python3
"""Exercise the opt-in share-capture adapter and wait for one real frame."""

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
        events.put(json.loads(line))


def wait_event(events: "queue.Queue[dict]", kind: str, timeout: float) -> dict | None:
    deadline = time.monotonic() + timeout
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return None
        try:
            event = events.get(timeout=remaining)
        except queue.Empty:
            return None
        if event.get("type") == kind:
            return event


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="src-tauri/target/debug/CC-Flash")
    parser.add_argument("--timeout", type=float, default=8.0)
    parser.add_argument("--require", action="store_true")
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
    assert process.stdin and process.stdout
    events: "queue.Queue[dict]" = queue.Queue()
    threading.Thread(target=read_events, args=(process.stdout, events), daemon=True).start()

    session_id = "sh_capture_smoke"
    process.stdin.write(
        json.dumps(
            {
                "v": 5,
                "type": "prepare-session",
                "sessionId": session_id,
                "source": "screen",
                "sourceLabel": "capture smoke",
            }
        )
        + "\n"
    )
    process.stdin.flush()
    capabilities = wait_event(events, "capabilities", 3)
    if capabilities is None:
        raise SystemExit("worker did not report capabilities")
    if not capabilities.get("capture"):
        reason = capabilities.get("reason", "capture unavailable")
        process.stdin.write(
            json.dumps({"v": 5, "type": "stop", "sessionId": session_id}) + "\n"
        )
        process.stdin.flush()
        process.stdin.close()
        process.wait(timeout=5)
        message = f"capture skipped: {reason}"
        if args.require:
            raise SystemExit(message)
        print(message)
        return

    process.stdin.write(
        json.dumps(
            {
                "v": 5,
                "type": "start-capture",
                "sessionId": session_id,
                "source": "screen",
                "sourceLabel": "capture smoke",
            }
        )
        + "\n"
    )
    process.stdin.flush()
    first_frame = wait_event(events, "first-frame", args.timeout)
    process.stdin.write(
        json.dumps({"v": 5, "type": "stop", "sessionId": session_id}) + "\n"
    )
    process.stdin.flush()
    process.stdin.close()
    code = process.wait(timeout=5)
    if code != 0:
        stderr = process.stderr.read() if process.stderr else ""
        raise SystemExit(f"worker exited {code}: {stderr}")
    if first_frame is None:
        message = "capture adapter did not produce a frame"
        if args.require:
            raise SystemExit(message)
        print(message)
        return
    if first_frame["width"] <= 0 or first_frame["height"] <= 0:
        raise AssertionError(f"invalid first frame: {first_frame}")
    print(
        "share capture smoke passed:",
        capabilities["screenPermission"],
        f"{first_frame['width']}x{first_frame['height']}",
    )


if __name__ == "__main__":
    main()
