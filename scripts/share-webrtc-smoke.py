#!/usr/bin/env python3
"""Smoke-test worker WebRTC SDP, DTLS, SCTP and the v5 viewer page."""

from __future__ import annotations

import argparse
import json
import queue
import subprocess
import threading
import time
from pathlib import Path

from playwright.sync_api import sync_playwright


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


def send(process: subprocess.Popen, payload: dict) -> None:
    assert process.stdin
    process.stdin.write(json.dumps(payload) + "\n")
    process.stdin.flush()


def offer_for(
    process: subprocess.Popen,
    events: "queue.Queue[dict]",
    session_id: str,
    capture: bool = False,
) -> str:
    send(
        process,
        {
            "v": 5,
            "type": "prepare-session",
            "sessionId": session_id,
            "source": "screen",
            "sourceLabel": "WebRTC smoke",
        },
    )
    send(process, {"v": 5, "type": "start-web-rtc", "sessionId": session_id})
    offer = wait_event(events, {"web-rtc-offer"}, 15)
    sdp = offer["sdp"]
    assert sdp.startswith("v=0")
    assert "m=video " in sdp
    assert "m=application " in sdp
    assert "a=candidate:" in sdp
    if capture:
        send(
            process,
            {
                "v": 5,
                "type": "start-capture",
                "sessionId": session_id,
                "source": "window",
                "sourceLabel": "",
            },
        )
        first = wait_event(events, {"first-frame"}, 15)
        assert first["width"] > 0 and first["height"] > 0
    return sdp


def browser_answer(page, sdp: str) -> str:
    return page.evaluate(
        """async ({sdp}) => {
          const pc = new RTCPeerConnection({
            iceServers: [],
            bundlePolicy: 'max-bundle',
          });
          window.smokePc = pc;
          window.smokeState = 'new';
          window.smokeChannels = {};
          window.smokeTracks = 0;
          pc.ontrack = (event) => {
            window.smokeTracks = event.streams[0]?.getTracks().length || 1;
          };
          pc.ondatachannel = (event) => {
            const label = event.channel.label;
            window.smokeChannels[label] = event.channel.readyState;
            event.channel.onopen = () => { window.smokeChannels[label] = 'open'; };
            event.channel.onclose = () => { window.smokeChannels[label] = 'closed'; };
          };
          pc.onconnectionstatechange = () => { window.smokeState = pc.connectionState; };
          await pc.setRemoteDescription({type: 'offer', sdp});
          const answer = await pc.createAnswer();
          await pc.setLocalDescription(answer);
          if (pc.iceGatheringState !== 'complete') {
            await new Promise((resolve) => {
              const finish = () => {
                if (pc.iceGatheringState !== 'complete') return;
                pc.removeEventListener('icegatheringstatechange', finish);
                clearTimeout(timer);
                resolve();
              };
              const timer = setTimeout(finish, 6000);
              pc.addEventListener('icegatheringstatechange', finish);
            });
          }
          return pc.localDescription.sdp;
        }""",
        {"sdp": sdp},
    )


def wait_browser_connected(page, timeout: float) -> dict:
    deadline = time.monotonic() + timeout
    state = {}
    while time.monotonic() < deadline:
        state = page.evaluate(
            "() => ({state: window.smokeState, channels: window.smokeChannels, tracks: window.smokeTracks})"
        )
        if (
            state["state"] == "connected"
            and state.get("channels", {}).get("cc-control") == "open"
            and len(state.get("channels", {})) == 1
        ):
            return state
        page.wait_for_timeout(200)
    raise AssertionError(f"browser did not connect: {state}")


def wait_video_frames(page, timeout: float) -> int:
    deadline = time.monotonic() + timeout
    frames = 0
    while time.monotonic() < deadline:
        frames = page.evaluate(
            """async () => {
              const stats = await window.smokePc.getStats();
              let decoded = 0;
              stats.forEach((report) => {
                if (report.type === 'inbound-rtp' && report.kind === 'video') {
                  decoded = Math.max(decoded, report.framesDecoded || 0);
                }
              });
              return decoded;
            }"""
        )
        if frames > 0:
            return frames
        page.wait_for_timeout(250)
    raise AssertionError(f"video frames were not decoded: {frames}")


def mock_viewer_connect(
    page,
    sdp: str,
) -> str:
    page.add_init_script(
        """
        try { sessionStorage.setItem('ccflash-share-session', 'sh_viewer_webrtc_smoke'); } catch (_) {}
        class MockWebSocket {
          static OPEN = 1; static CLOSED = 3;
          constructor(url) { this.url=url; this.readyState=1; this.sent=[]; window.__ws=this; }
          send(data) { this.sent.push(data); }
          close() { this.readyState=3; }
        }
        window.WebSocket=MockWebSocket;
        """
    )
    viewer = Path(__file__).resolve().parents[1] / "src-tauri/src/share/viewer.html"
    page.goto(viewer.as_uri(), wait_until="load")
    page.click("#joinButton")
    state = {
        "v": 5,
        "type": "state",
        "session": {
            "version": 5,
            "sessionId": "sh_viewer_webrtc_smoke",
            "revision": 1,
            "state": "view-only",
            "source": "screen",
            "sourceLabel": "WebRTC smoke",
            "permission": "control-requestable",
            "createdAtMs": 0,
            "ticketExpiresInSec": None,
            "safetyCode": "4821",
            "viewer": {
                "id": "viewer",
                "name": "browser",
                "platform": "browser",
                "connectedAtMs": 0,
                "resumeExpiresInSec": 120,
                "peer": "127.0.0.1",
            },
            "requestId": None,
            "requestKind": None,
            "epoch": 1,
            "pausedReason": None,
            "endedReason": None,
            "capabilities": {
                "view": True,
                "requestControl": True,
                "input": False,
                "media": False,
                "reason": "正在建立媒体",
            },
            "transport": {
                "media": "unavailable",
                "control": "unavailable",
                "path": "lan-or-tailnet",
            },
            "metrics": {
                "targetWidth": 1920,
                "targetHeight": 1080,
                "targetFps": 30,
                "targetBitrateBps": 6000000,
            },
        },
    }
    offer = {
        "v": 5,
        "type": "webrtc-offer",
        "sessionId": "sh_viewer_webrtc_smoke",
        "sdp": sdp,
    }
    page.evaluate(
        "([state, offer]) => { window.__ws.onopen(); window.__ws.onmessage({data: JSON.stringify(state)}); window.__ws.onmessage({data: JSON.stringify(offer)}); }",
        [state, offer],
    )
    quality_text = page.locator("#qualityText").inner_text()
    if quality_text != "1080p · 30 fps · 1920×1080":
        raise AssertionError(f"viewer quality metrics mismatch: {quality_text!r}")
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        answer = page.evaluate(
            """() => {
              for (const raw of window.__ws.sent) {
                try {
                  const message = JSON.parse(raw);
                  if (message.type === 'media-answer') return message.sdp;
                } catch (_) {}
              }
              return null;
            }"""
        )
        if answer:
            return answer
        page.wait_for_timeout(200)
    raise AssertionError("viewer did not produce a media answer")


def wait_viewer_ws_message(page, kind: str, timeout: float) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        messages = page.evaluate(
            """() => window.__ws.sent.flatMap((raw) => {
              try { return [JSON.parse(raw)]; } catch (_) { return []; }
            })"""
        )
        if any(message.get("type") == kind for message in messages):
            return
        page.wait_for_timeout(200)
    raise AssertionError(f"viewer did not send {kind} over /ws/share")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="src-tauri/target/debug/CC-Flash")
    parser.add_argument(
        "--capture",
        action="store_true",
        help="Capture the real screen and require decoded video frames",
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
    events: "queue.Queue[dict]" = queue.Queue()
    assert process.stdout
    threading.Thread(target=read_events, args=(process.stdout, events), daemon=True).start()
    try:
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(headless=True)

            direct = browser.new_page()
            direct.goto("about:blank")
            direct_offer = offer_for(
                process,
                events,
                "sh_webrtc_direct_smoke",
                capture=args.capture,
            )
            answer = browser_answer(direct, direct_offer)
            send(
                process,
                {
                    "v": 5,
                    "type": "browser-answer",
                    "sessionId": "sh_webrtc_direct_smoke",
                    "sdp": answer,
                },
            )
            wait_event(events, {"web-rtc-connected"}, 15)
            direct_state = wait_browser_connected(direct, 12)
            assert direct_state["tracks"] >= 1
            if args.capture:
                wait_video_frames(direct, 15)

            viewer = browser.new_page(viewport={"width": 1280, "height": 900})
            viewer_answer = mock_viewer_connect(
                viewer,
                offer_for(
                    process,
                    events,
                    "sh_viewer_webrtc_smoke",
                ),
            )
            send(
                process,
                {
                    "v": 5,
                    "type": "browser-answer",
                    "sessionId": "sh_viewer_webrtc_smoke",
                    "sdp": viewer_answer,
                },
            )
            wait_event(events, {"web-rtc-connected"}, 15)
            viewer.wait_for_timeout(300)
            assert viewer.locator("#mediaState").inner_text() in {"媒体已连接", "正在验证媒体"}
            wait_viewer_ws_message(viewer, "telemetry", 3)
            browser.close()
    finally:
        send(process, {"v": 5, "type": "stop", "sessionId": "sh_webrtc_smoke"})
        try:
            process.wait(timeout=3)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()

    print(
        "share WebRTC smoke passed: SDP, DTLS, SCTP, single cc-control channel, "
        "video track and /ws/share telemetry"
    )


if __name__ == "__main__":
    main()
