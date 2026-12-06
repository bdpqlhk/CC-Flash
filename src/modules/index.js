import { createModuleRegistry, defineModule } from "./registry.js";

// 新增页面时在此登记: 旧入口别名、环境边界和标题只维护一份。
const APP_MODULES = [
  defineModule("transfer", {
    title: "消息发送", order: 10,
    aliases: ["files", "chat", "discover"],
  }),
  defineModule("service", {
    title: "服务中心", order: 20,
    available: ({ isDesktop, previewMobile }) => isDesktop || previewMobile,
  }),
  defineModule("settings", {
    title: "CC设置", order: 30,
    available: ({ isDesktop, previewMobile }) => isDesktop || previewMobile,
  }),
  defineModule("pet", {
    title: "悬浮二维码", order: 40, navigation: false,
    available: ({ isQrPetWindow }) => isQrPetWindow,
  }),
];

export function createAppModules(context) {
  return createModuleRegistry(APP_MODULES, context);
}
