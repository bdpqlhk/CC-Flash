import test from "node:test";
import assert from "node:assert/strict";
import { nextTick, ref } from "vue";
import { createAppModules } from "./modules/index.js";
import { useViewRouter } from "./app/useViewRouter.js";

function createRouter(overrides = {}) {
  const options = {
    initialView: "transfer",
    modules: createAppModules({
      isDesktop: true, previewMobile: false, isRealDesktop: true,
      mobileShell: false, isQrPetWindow: false,
    }),
    isQrPetWindow: false,
    mobileShell: false,
    isNarrowOf: () => ref(false),
    fileSheetOpen: ref(false),
    plusOpen: ref(false),
    moreOpen: ref(false),
    mobileFileSelect: ref(false),
    fileDot: ref(false),
    deviceInlineOpen: ref(false),
    markChatSeen: () => {},
    scrollChats: () => {},
    autoGrowInput: () => {},
    prefetchPageTickets: () => {},
    diagTick: () => {},
    ...overrides,
  };
  return { router: useViewRouter(options), options };
}

test("legacy views and unavailable views resolve without losing the active module title", () => {
  const { router } = createRouter();
  for (const legacy of ["files", "chat", "discover"]) {
    router.setView(legacy);
    assert.equal(router.view.value, "transfer");
  }
  router.setView("settings");
  assert.equal(router.view.value, "settings");
  assert.equal(router.viewTitle.value, "CC设置");
  router.setView("mirror");
  assert.equal(router.view.value, "mirror");
  assert.equal(router.viewTitle.value, "手机投屏");
});

test("browser settings and service entries fall back to transfer", () => {
  const modules = createAppModules({ isDesktop: false, previewMobile: false, isRealDesktop: false });
  const { router } = createRouter({ modules });
  router.setView("settings");
  assert.equal(router.view.value, "transfer");
  router.setView("service");
  assert.equal(router.view.value, "transfer");
});

test("mobile tabs keep overlay ordering and clear the file badge only for files", async () => {
  const prefetch = [];
  const { router, options } = createRouter({ mobileShell: true, prefetchPageTickets: () => prefetch.push("files") });
  assert.equal(router.mobileTabbed.value, true);
  router.setMobileTab("devices");
  assert.equal(router.view.value, "transfer");
  assert.equal(options.deviceInlineOpen.value, true);
  assert.equal(router.mobileTab.value, "devices");
  options.fileDot.value = true;
  router.setMobileTab("files");
  assert.equal(options.fileDot.value, false);
  assert.equal(options.fileSheetOpen.value, true);
  await nextTick();
  assert.deepEqual(prefetch, ["files"]);
  router.setMobileTab("config");
  assert.equal(router.view.value, "settings");
  assert.equal(options.deviceInlineOpen.value, false);
  assert.equal(options.fileSheetOpen.value, false);
  assert.equal(router.mobileTab.value, "config");
});

test("leaving a narrow non-transfer view closes file and device overlays", () => {
  const narrow = ref(true);
  const { router, options } = createRouter({ isNarrowOf: () => narrow });
  options.fileSheetOpen.value = true;
  options.deviceInlineOpen.value = true;
  router.setView("settings");
  assert.equal(options.fileSheetOpen.value, false);
  assert.equal(options.deviceInlineOpen.value, false);
});

test("pet is available only for the dedicated pet window", () => {
  const pet = createRouter({
    initialView: "pet",
    isQrPetWindow: true,
    modules: createAppModules({
      isDesktop: true, previewMobile: false, isRealDesktop: true,
      mobileShell: false, isQrPetWindow: true,
    }),
  });
  assert.equal(pet.router.view.value, "pet");
  assert.equal(pet.router.viewTitle.value, "悬浮二维码");
  const normal = createRouter({ initialView: "pet" });
  assert.equal(normal.router.view.value, "transfer");
});
