#!/usr/bin/env python3
"""Exercise the share-encode feature with a real frame and H.264 statistics."""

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


def even_dimension(value: float) -> int:
    return max(2, int(value + 0.5)) & ~1


def expected_encode_size(source_width: int, source_height: int, quality: str) -> tuple[int, int]:
    max_width, max_height = (1920, 1080) if quality == "hd" else (1280, 720)
    if source_width <= 0 or source_height <= 0:
        raise AssertionError(f"invalid source size: {source_width}x{source_height}")
    scale = min(max_width / source_width, max_height / source_height, 1.0)
    return (
        even_dimension(source_width * scale),
        even_dimension(source_height * scale),
    )


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="src-tauri/target/debug/CC-Flash")
    parser.add_argument("--timeout", type=float, default=12.0)
    parser.add_argument("--quality", choices=("smooth", "hd"), default="smooth")
    parser.add_argument(
        "--duration",
        type=float,
        default=0.0,
        help="collect continuous encode statistics for this many seconds",
    )
    parser.add_argument("--max-first-frame-ms", type=int, default=0)
    parser.add_argument("--max-encode-us", type=int, default=0)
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

    session_id = "sh_encode_smoke"
    process.stdin.write(
        json.dumps(
            {
                "v": 5,
                "type": "prepare-session",
                "sessionId": session_id,
                "source": "screen",
                "sourceLabel": "encode smoke",
                "quality": {
                    "profile": args.quality,
                    "width": 1920 if args.quality == "hd" else 1280,
                    "height": 1080 if args.quality == "hd" else 720,
                    "fps": 30 if args.quality == "hd" else 15,
                    "bitrateBps": 6_000_000 if args.quality == "hd" else 2_500_000,
                },
            }
        )
        + "\n"
    )
    process.stdin.flush()
    capabilities = wait_event(events, "capabilities", 3)
    if capabilities is None:
        raise SystemExit("worker did not report capabilities")
    if not capabilities.get("capture") or not capabilities.get("encode"):
        process.stdin.write(
            json.dumps({"v": 5, "type": "stop", "sessionId": session_id}) + "\n"
        )
        process.stdin.flush()
        process.stdin.close()
        process.wait(timeout=5)
        raise SystemExit(f"H.264 not available: {capabilities.get('reason')}")

    process.stdin.write(
        json.dumps(
            {
                "v": 5,
                "type": "start-capture",
                "sessionId": session_id,
                "source": "screen",
                "sourceLabel": "encode smoke",
            }
        )
        + "\n"
    )
    process.stdin.flush()
    first_frame = wait_event(events, "first-frame", args.timeout)
    stats = None
    deadline = time.monotonic() + (args.duration if args.duration > 0 else args.timeout)
    while time.monotonic() < deadline:
        candidate = wait_event(events, "encode-stats", deadline - time.monotonic())
        if candidate is None:
            break
        stats = candidate
        if args.duration <= 0:
            break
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
        raise SystemExit("no first frame")
    if stats is None:
        raise SystemExit("no H.264 statistics")
    # A static desktop legitimately produces one keyframe and then encoder skips.
    # Continuous 1080p30 throughput is covered by the release encode benchmark.
    if stats["frames"] < 1 or stats["bytes"] <= 0 or stats["lastEncodeUs"] <= 0:
        raise AssertionError(f"invalid encode stats: {stats}")
    expected_width, expected_height = expected_encode_size(
        int(first_frame["width"]), int(first_frame["height"]), args.quality
    )
    encoded_size = (int(stats["width"]), int(stats["height"]))
    if encoded_size != (expected_width, expected_height):
        raise AssertionError(
            f"encoded size {encoded_size[0]}x{encoded_size[1]} does not match "
            f"{expected_width}x{expected_height} for {args.quality}"
        )
    first_frame_ms = first_frame.get("elapsedMs")
    if first_frame_ms is None:
        raise AssertionError("first-frame event is missing elapsedMs")
    if args.max_first_frame_ms and first_frame_ms > args.max_first_frame_ms:
        raise AssertionError(
            f"first frame {first_frame_ms}ms exceeds {args.max_first_frame_ms}ms"
        )
    if args.max_encode_us and stats["lastEncodeUs"] > args.max_encode_us:
        raise AssertionError(
            f"last encode {stats['lastEncodeUs']}us exceeds {args.max_encode_us}us"
        )
    print(
        "share encode smoke passed:",
        f"quality={args.quality}",
        f"capture {first_frame['width']}x{first_frame['height']}",
        f"encode {stats['width']}x{stats['height']}",
        f"first_frame_ms={first_frame_ms}",
        f"last_encode_us={stats['lastEncodeUs']}",
        f"frames={stats['frames']}",
        f"bytes={stats['bytes']}",
    )


if __name__ == "__main__":
    main()
