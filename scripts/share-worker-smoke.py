#!/usr/bin/env python3
"""Smoke-test the v5 --share-host NDJSON protocol without starting Tauri."""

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


def wait_event(events: "queue.Queue[dict]", kind: str, timeout: float) -> dict:
    deadline = time.monotonic() + timeout
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError(f"timed out waiting for {kind}")
        event = events.get(timeout=remaining)
        if event.get("type") == kind:
            return event


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--binary",
        default="src-tauri/target/debug/CC-Flash",
        help="path to the built CC-Flash executable",
    )
    parser.add_argument(
        "--allow-capture",
        action="store_true",
        help="accept capture=true when the share-capture feature is built",
    )
    parser.add_argument(
        "--allow-encode",
        action="store_true",
        help="accept encode=true when the share-encode feature is built",
    )
    parser.add_argument(
        "--allow-input",
        action="store_true",
        help="accept input=true when the share-input feature is built",
    )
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

    session_id = "sh_worker_smoke"
    process.stdin.write(
        json.dumps(
            {
                "v": 5,
                "type": "prepare-session",
                "sessionId": session_id,
                "source": "screen",
                "sourceLabel": "smoke screen",
            }
        )
        + "\n"
    )
    process.stdin.flush()

    capabilities = wait_event(events, "capabilities", 3)
    if not args.allow_capture and capabilities.get("capture"):
        raise AssertionError(f"default build reported capture without feature: {capabilities}")
    if not args.allow_encode and capabilities.get("encode"):
        raise AssertionError(f"default build reported encoding without feature: {capabilities}")
    if not args.allow_input and capabilities.get("input"):
        raise AssertionError(f"default build reported input without feature: {capabilities}")
    if capabilities.get("webrtc"):
        raise AssertionError(f"unsupported adapter reported fake capability: {capabilities}")
    if capabilities.get("screenPermission") not in {"granted", "denied", "unknown", "not-required"}:
        raise AssertionError(f"invalid screen permission: {capabilities}")
    if capabilities.get("inputPermission") not in {"granted", "denied", "unknown", "not-required"}:
        raise AssertionError(f"invalid input permission: {capabilities}")
    first = wait_event(events, "heartbeat", 3)
    second = wait_event(events, "heartbeat", 4)
    if second["seq"] <= first["seq"]:
        raise AssertionError("worker heartbeat sequence did not advance")

    process.stdin.write(
        json.dumps(
            {
                "v": 5,
                "type": "start-capture",
                "sessionId": session_id,
                "source": "screen",
                "sourceLabel": "smoke screen",
            }
        )
        + "\n"
    )
    process.stdin.flush()

    process.stdin.write(
        json.dumps(
            {
                "v": 5,
                "type": "release-all",
                "sessionId": session_id,
                "epoch": 7,
                "reason": "smoke-stop",
            }
        )
        + "\n"
    )
    process.stdin.write(
        json.dumps({"v": 5, "type": "stop", "sessionId": session_id}) + "\n"
    )
    process.stdin.flush()
    released = wait_event(events, "released", 3)
    if released["epoch"] != 7:
        raise AssertionError(f"unexpected release epoch: {released}")
    process.stdin.close()
    code = process.wait(timeout=5)
    if code != 0:
        stderr = process.stderr.read() if process.stderr else ""
        raise AssertionError(f"worker exited {code}: {stderr}")
    print(
        "share worker smoke passed:",
        capabilities["platform"],
        f"heartbeat {first['seq']}->{second['seq']}",
    )


if __name__ == "__main__":
    main()
