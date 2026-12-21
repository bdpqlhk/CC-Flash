import test from "node:test";
import assert from "node:assert/strict";
import { createAppModules } from "./modules/index.js";
import { createModuleRegistry, defineModule } from "./modules/registry.js";

const context = { isDesktop: true, previewMobile: false, isRealDesktop: true, mobileShell: false, isQrPetWindow: false };
const modules = () => createAppModules(context);

test("legacy view ids resolve to transfer and keep their titles centralized", () => {
  const app = modules();
  for (const legacy of ["files", "chat", "discover"]) assert.equal(app.resolve(legacy), "transfer");
  for (const alias of ["phone", "phone-mirror", "cast"]) assert.equal(app.resolve(alias), "mirror");
  assert.equal(app.resolve("service"), "service");
  assert.equal(app.title("service"), "服务中心");
  assert.equal(app.title("mirror"), "手机投屏");
  assert.equal(app.title("missing", "消息发送"), "消息发送");
});

test("browser and non-pet contexts reject unavailable views", () => {
  const browser = createAppModules({ ...context, isDesktop: false, isRealDesktop: false });
  assert.equal(browser.resolve("settings"), "transfer");
  assert.equal(browser.resolve("service"), "transfer");
  assert.equal(browser.resolve("mirror"), "transfer");
  assert.equal(browser.resolve("pet"), "transfer");
  const pet = createAppModules({ ...context, isQrPetWindow: true });
  assert.equal(pet.resolve("pet"), "pet");
  assert.equal(pet.isVisible("pet"), false);
});

test("phone mirror preview is visible only in the desktop or explicit preview context", () => {
  assert.equal(modules().isVisible("mirror"), true);
  const preview = createAppModules({ ...context, isRealDesktop: false, previewMirror: true });
  assert.equal(preview.resolve("mirror"), "mirror");
  assert.equal(preview.isVisible("mirror"), true);
  const browser = createAppModules({ ...context, isRealDesktop: false, previewMirror: false });
  assert.equal(browser.isVisible("mirror"), false);
});

test("unknown, empty and malformed views fall back to the default module", () => {
  const app = modules();
  for (const input of ["does-not-exist", "", null, undefined, {}, 42]) {
    assert.equal(app.resolve(input), "transfer");
  }
  assert.equal(app.isVisible("service"), true);
});

test("registry rejects duplicate ids, alias conflicts and a missing default", () => {
  const transfer = defineModule("transfer", { title: "消息发送" });
  assert.throws(() => createModuleRegistry([transfer, transfer]), /重复注册模块/);
  assert.throws(() => createModuleRegistry([
    transfer,
    defineModule("files", { aliases: ["transfer"] }),
  ]), /模块别名冲突/);
  assert.throws(() => createModuleRegistry([defineModule("settings")]), /缺少默认模块/);
});
