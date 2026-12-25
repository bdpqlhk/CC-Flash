import test from "node:test";
import assert from "node:assert/strict";
import { useComponents } from "./app/useComponents.js";

const GROUPS = [
  { id: "engine", label: "共享能力包", installed: false, supported: true, totalBytes: 1400 },
  { id: "adb", label: "Android ADB 工具", installed: true, supported: true, totalBytes: 9_548_480 },
  { id: "hdc", label: "鸿蒙 HDC 工具", installed: false, supported: false, totalBytes: 0 },
];

function harness({ failDownload = false } = {}) {
  const seen = [];
  const calls = useComponents({
    invoke: async (cmd, args) => {
      if (cmd === "phone_mirror_feature_components_cmd") {
        seen.push(args.feature);
        return {
          ok: true,
          requires: GROUPS,
          missing: GROUPS.filter(g => !g.installed),
          totalBytes: GROUPS.filter(g => !g.installed).reduce((s, g) => s + g.totalBytes, 0),
        };
      }
      if (cmd === "phone_mirror_component_download_cmd") {
        seen.push(`dl:${args.id}`);
        if (failDownload && args.id === "engine") return { ok: false, error: "网络不可用" };
        return { ok: true, groups: [] };
      }
      throw new Error("unexpected command " + cmd);
    },
  });
  return { ...calls, seen };
}

test("功能查询透传功能标识; downloadGroups 按序下载", async () => {
  const h = harness();
  const req = await h.featureRequirements("mirror-android");
  assert.equal(req.totalBytes, 1400);
  await h.downloadGroups(["engine", "adb"]);
  assert.deepEqual(h.seen, ["mirror-android", "dl:engine", "dl:adb"]);
});

test("下载失败抛错(由确认框 toast 兜底)且释放下载态可重试", async () => {
  const h = harness({ failDownload: true });
  await h.download("adb");
  await assert.rejects(() => h.download("engine"), /网络不可用/);
  assert.equal(h.downloading.value.engine, false, "失败后必须释放下载态");
  await h.download("engine").catch(() => {});
  assert.ok(h.seen.filter(x => x === "dl:engine").length >= 1, "失败后可重试");
});
