import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const viewer = readFileSync(new URL("../src-tauri/src/share/viewer.html", import.meta.url), "utf8");

test("share viewer follows host themes instead of a fixed light palette", () => {
  assert.doesNotMatch(viewer, /<meta name="color-scheme" content="light">/);
  for (const theme of ["signal", "default", "rose", "purple", "amber", "mint"]) {
    assert.match(viewer, new RegExp(`data-theme="${theme}"`));
  }
  assert.match(viewer, /function applyAppearance\(theme, mode\)/);
  assert.match(viewer, /next\.uiTheme/);
  assert.match(viewer, /fetch\("\/api\/info"/);
});

test("share viewer maps pointer coordinates through the contained video rect", () => {
  assert.match(viewer, /function videoPoint\(event, clamp\)/);
  assert.match(viewer, /const offsetX = \(rect\.width - visibleWidth\) \/ 2/);
  assert.match(viewer, /const offsetY = \(rect\.height - visibleHeight\) \/ 2/);
  const down = viewer.indexOf('stage.addEventListener("pointerdown"');
  const move = viewer.indexOf("sendInput(point);", down);
  const button = viewer.indexOf('sendInput({ type: "pointer-button"', down);
  assert.ok(down >= 0 && move > down && button > move);
});

test("share viewer decorative colors stay driven by the active skin", () => {
  assert.doesNotMatch(viewer, /#9ba4b2|#ccd3de|#a9c2ff/i);
  assert.match(viewer, /muted: "var\(--faint\)"/);
  assert.match(viewer, /\.viewer-window-bar i\s*\{[^}]*background:\s*var\(--line-strong\)/);
  assert.match(viewer, /\.viewer-window-lines i:nth-child\(1\)\s*\{[^}]*background:\s*var\(--accent\)/);
});
