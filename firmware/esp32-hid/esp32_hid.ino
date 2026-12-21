// CC Flash · ESP32 硬件桥固件（BLE HID 键鼠组合）
//
// 原理：ESP32 以标准蓝牙键鼠身份广播（appearance=键盘外设，iOS 正常识别为 HID），
//       经 USB 串口接收 Mac(CC Flash) 的指令行，转成 HID 报文注入 iPhone。
//       iPhone 蓝牙配对一次即可用：零安装、免签名、免越狱。
//
// 串口行协议（115200, 8N1，与 CC Flash esp32_hid.rs 对齐）：
//   p                → 握手，回 "p"，随后紧跟一行当前状态（s connected / s disconnected）
//   m <dx> <dy> <b> <wheel>  → 鼠标（dx/dy/wheel 有符号 8bit，b=按钮位掩码 bit0 左键）
//   k <usage> <down> <mods>  → 键盘（HID usage；down 1/0；mods=modifier 键值位掩码）
//   r                → 全释放（松开所有按键）
//   s <text>         → ESP32 → Mac 状态上报（connected / disconnected），非指令；
//                      跳变时立即上报 + 每 1s 心跳重发（Mac 端按行去重，漏掉跳变也能自愈）
//
// 广播自愈（必须）：ESP32-BLE-Combo 的 BleConnectionStatus::onDisconnect 只置 connected=false，
//   不会重新开广播；Bluedroid 连上即自动停广播、断开不自动恢复——任何一次断线后板子就从
//   iPhone 的扫描里"消失"（列表里只剩缓存名字，点配对永远转圈），只有重新上电才恢复。
//   loop() 在未连接时周期性重新拉起广播（已在广播时调用只在 Bluedroid 内部返回错误码，无副作用）。
//
// 依赖（Arduino IDE 库管理器安装）：
//   1. esp32 开发板核心（Boards Manager: esp32 by Espressif Systems）
//   2. BlynkGO/ESP32-BLE-Combo（GitHub，含 BLE 键盘+鼠标组合与 appearance 设置）
//      库地址: https://github.com/BlynkGO/ESP32-BLE-Combo
//
// 烧录后 iPhone「设置→蓝牙」选择「CC Flash 指针」配对即完成全部手机侧操作。

#include <BleCombo.h>
#include <BLEDevice.h>   // BLEDevice::startAdvertising()：库的 BleCombo.h 不带此头，广播自愈需要

// 广播设备名（iPhone 蓝牙列表里显示的名字）
static const char* DEVICE_NAME = "CC Flash 指针";

static const unsigned long STATE_HEARTBEAT_MS = 1000;  // 状态心跳周期
static const unsigned long ADV_HEAL_INTERVAL_MS = 3000; // 未连接时重新拉起广播的兜底周期
static const unsigned long BLE_INIT_GRACE_MS = 1500;    // 开机后等 BLE 任务初始化的宽限

// 键盘实例（设备名可自定义；appearance 由库广播为 HID 键盘类别）
BleComboKeyboard bleKeyboard(DEVICE_NAME, "CC Flash", 100);

// 鼠标实例（库提供全局 Mouse）
// extern BleComboMouse Mouse;

static bool lastConnected = false;
static unsigned long lastStateReportMs = 0;
static unsigned long lastAdvHealMs = 0;

// 上报连接状态：跳变时立即发；否则按心跳周期重发（Mac 端按行去重）。
// 只在跳变时上报是不够的——iPhone 先连上板子、Mac 后开会话时，板子不会再发 s connected，
// Mac 端能力位就永远停在 unavailable（投屏页一直"仅观看"）。
static void reportState(bool connected, bool force) {
  unsigned long now = millis();
  if (!force && connected == lastConnected && now - lastStateReportMs < STATE_HEARTBEAT_MS) return;
  // 注：主机没进程开口时心跳不会被丢——macOS 仍持续读 USB IN 端点进 tty 队列，下次开口会把积压
  // 一口气吐出来（实测约 1 条/秒）；HWCDC 的 Serial 布尔值在核心 2.0.17 里与 DTR/开口无关（只要主机
  // 曾经通信过就恒为真），无法据此静默。Mac 端按行去重且握手扫到 p 即止，积压无害，不要再追。
  lastConnected = connected;
  lastStateReportMs = now;
  Serial.println(connected ? "s connected" : "s disconnected");
}

// 广播自愈：未连接时确保广播在跑。断开跳变的那一轮立即拉起，之后每 ADV_HEAL_INTERVAL_MS 兜底一次
// （覆盖"iPhone 连接尝试被取消/超时导致广播被停、但 isConnected 从未变过"的情况）。
// 开机 1.5s 内不碰：BLE 在 taskServer 异步任务里初始化，过早调用只会得到错误码，但没必要。
static void ensureAdvertising(bool connected, bool justChanged) {
  if (connected) return;
  unsigned long now = millis();
  if (now < BLE_INIT_GRACE_MS) return;
  if (!justChanged && now - lastAdvHealMs < ADV_HEAL_INTERVAL_MS) return;
  lastAdvHealMs = now;
  BLEDevice::startAdvertising();
}

// 解析一行指令。返回 false 表示收到未知指令（忽略并继续）。
static void handleLine(String& line) {
  line.trim();
  if (line.length() == 0) return;

  char cmd = line.charAt(0);
  if (cmd == 'p') {
    Serial.println("p");                              // 握手应答
    reportState(bleKeyboard.isConnected(), true);      // 紧跟当前状态：Mac 端 attach 时立刻拿到真实能力位
    return;
  }
  if (cmd == 'r') {                // 全释放
    bleKeyboard.releaseAll();
    Mouse.release(MOUSE_LEFT);
    Mouse.release(MOUSE_RIGHT);
    return;
  }
  if (cmd == 'm') {                // m <dx> <dy> <buttons> <wheel>
    int space1 = line.indexOf(' ');
    int space2 = line.indexOf(' ', space1 + 1);
    int space3 = line.indexOf(' ', space2 + 1);
    int space4 = line.indexOf(' ', space3 + 1);
    if (space1 < 0 || space2 < 0 || space3 < 0 || space4 < 0) return;
    int dx  = line.substring(space1 + 1, space2).toInt();
    int dy  = line.substring(space2 + 1, space3).toInt();
    int btn = line.substring(space3 + 1, space4).toInt();
    int wh  = line.substring(space4 + 1).toInt();
    // 库接口为 signed char(±127)，Rust 侧已分帧，这里仅兜底 clamp。
    // BleComboMouse::buttons() 是私有接口不可用：按位转 press/release（bit0 左键 / bit1 右键），
    // 先按键后位移，拖动帧不会先发出一次"未按键"的位移。
    if (btn & 0x01) Mouse.press(MOUSE_LEFT); else Mouse.release(MOUSE_LEFT);
    if (btn & 0x02) Mouse.press(MOUSE_RIGHT); else Mouse.release(MOUSE_RIGHT);
    if (dx != 0 || dy != 0 || wh != 0) {
      Mouse.move((signed char)constrain(dx, -127, 127),
                 (signed char)constrain(dy, -127, 127),
                 (signed char)constrain(wh, -127, 127));
    }
    return;
  }
  if (cmd == 'k') {                // k <usage> <down> <mods>
    int space1 = line.indexOf(' ');
    int space2 = line.indexOf(' ', space1 + 1);
    int space3 = line.indexOf(' ', space2 + 1);
    if (space1 < 0 || space2 < 0 || space3 < 0) return;
    int usage = line.substring(space1 + 1, space2).toInt();
    int down  = line.substring(space2 + 1, space3).toInt();
    int mods  = line.substring(space3 + 1).toInt();
    if (usage < 0x04 || usage > 0xDF) return;
    if (down) {
      bleKeyboard.press((uint8_t)usage);
      // modifier 组合键（Ctrl 0x01 / Shift 0x02 / Alt 0x04 / Cmd 0x08）：
      // 库的 press 以普通键位承载 modifier usage(0xE0-0xE7)，host 普遍兼容
      if (mods & 0x01) bleKeyboard.press(0xE0);
      if (mods & 0x02) bleKeyboard.press(0xE1);
      if (mods & 0x04) bleKeyboard.press(0xE2);
      if (mods & 0x08) bleKeyboard.press(0xE3);
    } else {
      bleKeyboard.release((uint8_t)usage);
      bleKeyboard.releaseAll();    // 保守释放，避免 host 端按键残留
    }
    return;
  }
  // 未知指令忽略（对端可继续会话）
}

void setup() {
  Serial.begin(115200);
  // 等待串口就绪（原生 USB CDC 板型需要；CP210x 板型立即就绪）
  while (!Serial && millis() < 3000) { delay(10); }
  bleKeyboard.begin();
}

void loop() {
  // 串口行读取
  static String line = "";
  while (Serial.available() > 0) {
    char ch = (char)Serial.read();
    if (ch == '\n') {
      handleLine(line);
      line = "";
    } else if (ch != '\r') {
      line += ch;
      if (line.length() > 128) line = "";   // 防御：无换行洪水
    }
  }
  // 连接状态上报（CC Flash 据此更新操控能力位与引导文案）+ 广播自愈
  bool connected = bleKeyboard.isConnected();
  bool changed = (connected != lastConnected);
  reportState(connected, changed);
  ensureAdvertising(connected, changed);
  delay(20);
}
