package app.ccflash.harmony;

import com.google.gson.Gson;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.huawei.hosscrcpy.api.HosRemoteConfig;
import com.huawei.hosscrcpy.api.HosRemoteDevice;
import com.huawei.hosscrcpy.api.ScreenCapCallback;
import io.grpc.Status;

import java.io.BufferedReader;
import java.io.DataOutputStream;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;

/** Minimal Arcflow-compatible bridge. stdout is framed H.264 only. */
public final class HarmonyMirror {
    private static final Gson JSON = new Gson();
    private static final AtomicBoolean stopping = new AtomicBoolean();
    private static final AtomicBoolean failing = new AtomicBoolean();
    private static final AtomicBoolean captureRetryUsed = new AtomicBoolean();
    private static final AtomicBoolean receivedFrame = new AtomicBoolean();
    private static final BlockingQueue<byte[]> frames = new ArrayBlockingQueue<byte[]>(8);
    private static volatile HosRemoteDevice device;
    private static volatile Process bridge;
    private static volatile long clock;
    private static boolean touchHeld;
    private static int touchX;
    private static int touchY;
    private static int controlWidth;
    private static int controlHeight;

    private static void event(String type, String message) {
        event(type, message, null);
    }

    private static void event(String type, String message, String detail) {
        JsonObject value = new JsonObject();
        value.addProperty("type", type);
        if (message != null) value.addProperty("message", message);
        if (detail != null) value.addProperty("detail", detail);
        System.err.println("CCFLASH_HARMONY " + JSON.toJson(value));
    }

    private static void fail(String message) {
        fail(message, null);
    }

    private static void fail(String message, String detail) {
        if (!failing.compareAndSet(false, true)) return;
        event("error", message, detail);
        new Thread(new Runnable() {
            @Override public void run() {
                shutdown();
                System.exit(2);
            }
        }, "ccflash-harmony-stop").start();
    }

    private static void enqueueFrame(byte[] packet) {
        while (!frames.offer(packet)) {
            frames.poll();
            if (stopping.get()) return;
        }
    }

    private static synchronized void shutdown() {
        if (!stopping.compareAndSet(false, true)) return;
        resetTouch();
        try {
            if (device != null) device.stopCaptureScreen();
        } catch (Throwable ignored) {}
        try {
            if (bridge != null) {
                bridge.destroy();
                if (!bridge.waitFor(2, TimeUnit.SECONDS)) bridge.destroyForcibly();
            }
        } catch (Throwable ignored) {}
    }

    private static synchronized void resetTouch() {
        if (!touchHeld || device == null) {
            touchHeld = false;
            return;
        }
        try {
            device.onTouchUp(touchX, touchY);
        } catch (Throwable ignored) {}
        touchHeld = false;
    }

    private static int[] screenPoint(JsonObject request, boolean refresh) {
        if (device == null) throw new IllegalStateException("device_not_ready");
        double nx = request.get("nx").getAsDouble();
        double ny = request.get("ny").getAsDouble();
        if (!Double.isFinite(nx) || !Double.isFinite(ny) || nx < 0 || nx > 1 || ny < 0 || ny > 1) {
            throw new IllegalArgumentException("invalid_point");
        }
        if (refresh || controlWidth <= 0 || controlHeight <= 0) {
            com.huawei.hosscrcpy.api.Size size = device.getScreenSize(false);
            if (size == null || size.width <= 0 || size.height <= 0) {
                throw new IllegalStateException("screen_size_unavailable");
            }
            controlWidth = size.width;
            controlHeight = size.height;
        }
        int x = Math.max(0, Math.min(controlWidth - 1, (int) Math.round(nx * (controlWidth - 1))));
        int y = Math.max(0, Math.min(controlHeight - 1, (int) Math.round(ny * (controlHeight - 1))));
        return new int[] { x, y };
    }

    private static synchronized void handleInput(String line) {
        if (line == null || line.trim().isEmpty() || line.length() > 16384) return;
        JsonObject request = JsonParser.parseString(line).getAsJsonObject();
        String op = request.get("op").getAsString();
        if ("touch".equals(op)) {
            String phase = request.get("phase").getAsString();
            int[] point = screenPoint(request, "down".equals(phase));
            touchX = point[0];
            touchY = point[1];
            if ("down".equals(phase)) {
                if (touchHeld) resetTouch();
                device.onTouchDown(touchX, touchY);
                touchHeld = true;
            } else if ("move".equals(phase)) {
                if (touchHeld) device.onTouchMove(touchX, touchY);
            } else if ("up".equals(phase) || "cancel".equals(phase)) {
                resetTouch();
            } else {
                throw new IllegalArgumentException("invalid_touch_phase");
            }
        } else if ("scroll".equals(op)) {
            int[] point = screenPoint(request, true);
            double vertical = request.get("vertical").getAsDouble();
            if (vertical < 0) device.onMouseWheelDown(point[0], point[1]);
            else if (vertical > 0) device.onMouseWheelUp(point[0], point[1]);
            device.onMouseWheelStop(point[0], point[1]);
        } else if ("reset".equals(op)) {
            resetTouch();
        } else if ("key".equals(op)) {
            if (!request.get("down").getAsBoolean()) return;
            int code = harmonyKeyCode(request.get("code").getAsInt());
            int meta = request.has("meta") ? request.get("meta").getAsInt() : 0;
            String command = "uitest uiInput keyEvent ";
            if ((meta & 4096) != 0) command += "2072 ";
            else if ((meta & 1) != 0) command += "2047 ";
            runInputCommand(command + code, false);
        } else if ("text".equals(op)) {
            String text = request.get("text").getAsString();
            if (text.isEmpty() || text.length() > 4096 || text.indexOf('\0') >= 0) {
                throw new IllegalArgumentException("invalid_text");
            }
            runInputCommand("uitest uiInput text " + shellQuote(text), true);
        } else {
            throw new IllegalArgumentException("unsupported_input");
        }
    }

    private static int harmonyKeyCode(int android) {
        switch (android) {
            case 3: return 1;
            case 4: return 2;
            case 187: return 10011;
            case 19: return 2012;
            case 20: return 2013;
            case 21: return 2014;
            case 22: return 2015;
            case 24: return 16;
            case 25: return 17;
            case 61: return 2049;
            case 62: return 2050;
            case 66: return 2054;
            case 67: return 2055;
            case 112: return 2071;
            case 111: return 2070;
            case 113: return 2072;
            case 114: return 2073;
            case 59: return 2047;
            case 60: return 2048;
            case 57: return 2045;
            case 58: return 2046;
            case 122: return 2081;
            case 123: return 2082;
            case 92: return 2068;
            case 93: return 2069;
            default:
                if (android >= 29 && android <= 54) return 2017 + android - 29;
                if (android >= 7 && android <= 16) return 2000 + android - 7;
                throw new IllegalArgumentException("unsupported_key");
        }
    }

    private static String shellQuote(String value) {
        return "'" + value.replace("'", "'\\''") + "'";
    }

    private static void runInputCommand(String command, boolean expectNoError) {
        if (device == null) throw new IllegalStateException("device_not_ready");
        String result = device.executeShellCommand(command, 5);
        if (result == null) result = "";
        String normalized = result.toLowerCase(java.util.Locale.ROOT);
        if (normalized.contains("10106102")) {
            throw new IllegalStateException("设备已锁屏，请先解锁手机后重试");
        }
        boolean failed = normalized.contains("[fail]")
                || normalized.contains("error:")
                || normalized.contains("not found")
                || normalized.contains("permission denied")
                || normalized.contains("no such");
        if (expectNoError && !normalized.contains("no error")) failed = true;
        if (failed) {
            throw new IllegalStateException("鸿蒙输入未完成，请检查当前页面和设备权限");
        }
    }

    public static void main(String[] args) {
        try {
            run(args);
        } catch (Throwable error) {
            String detail = error == null ? null : error.getMessage();
            fail("鸿蒙采集桥启动失败" + (detail == null || detail.isEmpty() ? "" : ": " + detail));
        }
    }

    private static void run(String[] args) throws Exception {
        final OutputStream media = System.out;
        System.setOut(System.err);
        BufferedReader input = new BufferedReader(new InputStreamReader(System.in, StandardCharsets.UTF_8));
        String line = input.readLine();
        if (line == null || line.length() > 16384) throw new IllegalArgumentException("Missing initialization");
        JsonObject init = JsonParser.parseString(line).getAsJsonObject();
        String serial = init.get("serial").getAsString();
        String hdc = init.get("hdc").getAsString();
        String hdcPort = init.get("hdcPort").getAsString();
        String videoBridge = init.get("videoBridge").getAsString();
        String tempDir = init.get("tempDir").getAsString();
        int scale = init.get("scale").getAsInt();
        String quality = init.get("quality").getAsString();

        ProcessBuilder bridgeBuilder = new ProcessBuilder(videoBridge, quality, tempDir);
        bridgeBuilder.redirectError(ProcessBuilder.Redirect.INHERIT);
        bridge = bridgeBuilder.start();
        final InputStream normalized = bridge.getInputStream();
        Thread output = new Thread(new Runnable() {
            @Override public void run() {
                byte[] buffer = new byte[64 * 1024];
                try {
                    int count;
                    while ((count = normalized.read(buffer)) != -1) {
                        media.write(buffer, 0, count);
                        media.flush();
                    }
                } catch (Throwable error) {
                    if (!stopping.get()) fail("video_pipe_failed");
                }
            }
        }, "ccflash-harmony-video");
        output.setDaemon(true);
        output.start();

        final DataOutputStream video = new DataOutputStream(bridge.getOutputStream());
        Thread writer = new Thread(new Runnable() {
            @Override public void run() {
                try {
                    while (!stopping.get()) {
                        byte[] frame = frames.poll(500, TimeUnit.MILLISECONDS);
                        if (frame == null) continue;
                        synchronized (video) {
                            video.write(frame);
                            video.flush();
                        }
                    }
                } catch (Throwable error) {
                    if (!stopping.get()) fail("video_write_failed");
                }
            }
        }, "ccflash-harmony-frames");
        writer.setDaemon(true);
        writer.start();

        Runtime.getRuntime().addShutdownHook(new Thread(new Runnable() {
            @Override public void run() { shutdown(); }
        }, "ccflash-harmony-shutdown"));

        HosRemoteConfig config = new HosRemoteConfig(serial);
        config.setHdcPath(hdc);
        config.setHdcPort(hdcPort);
        config.setExtensionName("ccflash-harmony.so", 5000);
        config.setScale(scale);
        config.setFrameRate(30);
        config.setBitRate(scale == 1 ? 8 : 4);
        config.setIFrameInterval(1000);
        config.setRepeatInterval(1000);
        clock = System.nanoTime();
        startCapture(config);
        String command;
        while (!stopping.get() && (command = input.readLine()) != null) {
            try {
                handleInput(command);
            } catch (Throwable error) {
                event("input_error", error == null ? "input_failed" : error.toString());
            }
        }
        shutdown();
    }

    private static void startCapture(final HosRemoteConfig config) {
        final HosRemoteDevice attempt;
        synchronized (HarmonyMirror.class) {
            if (stopping.get() || failing.get()) return;
            attempt = new HosRemoteDevice(config);
            device = attempt;
        }
        final AtomicBoolean attemptFailed = new AtomicBoolean();
        attempt.startCaptureScreen(new ScreenCapCallback() {
            @Override public void onReady() {
                if (!stopping.get() && !attemptFailed.get()) event("ready", null);
            }

            @Override public void onException(Throwable error) {
                if (!attemptFailed.compareAndSet(false, true) || stopping.get()) return;
                boolean unavailable = error != null
                        && Status.fromThrowable(error).getCode() == Status.Code.UNAVAILABLE;
                if (!unavailable) {
                    fail(error == null ? "鸿蒙画面采集失败" : error.toString());
                    return;
                }
                if (!receivedFrame.get() && captureRetryUsed.compareAndSet(false, true)) {
                    // The SDK tears down the failed gRPC channel before this callback.
                    // Use a fresh device after the callback unwinds so a failed attempt
                    // cannot tear down the replacement's HDC forwarding.
                    event("retry", null, error.toString());
                    Thread retry = new Thread(() -> {
                        try {
                            Thread.sleep(500);
                            startCapture(config);
                        } catch (InterruptedException interrupted) {
                            Thread.currentThread().interrupt();
                        } catch (Throwable retryError) {
                            fail("鸿蒙画面通道重连失败，请确认手机仍已连接并解锁后重试。", retryError.toString());
                        }
                    }, "ccflash-harmony-retry");
                    retry.setDaemon(true);
                    retry.start();
                } else {
                    fail("鸿蒙画面通道已断开，请确认手机仍已连接并解锁后重试。", error.toString());
                }
            }

            @Override public void onData(ByteBuffer buffer) {
                if (stopping.get() || attemptFailed.get()) return;
                int length = buffer.remaining();
                if (length <= 0 || length > 16 * 1024 * 1024) {
                    fail("invalid_frame");
                    return;
                }
                byte[] data = new byte[length];
                buffer.get(data);
                long timestamp = (System.nanoTime() - clock) / 1000L;
                byte[] packet = new byte[12 + length];
                ByteBuffer framed = ByteBuffer.wrap(packet);
                framed.putInt(length);
                framed.putLong(timestamp);
                framed.put(data);
                receivedFrame.set(true);
                enqueueFrame(packet);
            }
        });
    }
}
