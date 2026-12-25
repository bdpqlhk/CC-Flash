package com.ccflash.app

import android.app.Activity
import android.app.AlertDialog
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.util.Log
import android.view.View
import android.webkit.JavascriptInterface
import android.webkit.WebView
import android.widget.Toast
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import app.tauri.annotation.Command
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin

private const val SERVICE_STOPPED = "service-stopped-by-user"
private fun Context.servicePreferences() = getSharedPreferences("ccflash", Context.MODE_PRIVATE)
// A failed disk write must not undo the user's choice within this process.
@Volatile private var requestedStopInProcess: Boolean? = null
private fun Context.serviceStoppedByUser() =
  requestedStopInProcess ?: servicePreferences().getBoolean(SERVICE_STOPPED, false)
@Volatile private var keepAlivePaused = false

@TauriPlugin
class LocalServicePreferencePlugin(private val activity: Activity) : Plugin(activity) {
  @Command
  fun requestedStop(invoke: Invoke) {
    invoke.resolve(JSObject().put("stopped", activity.serviceStoppedByUser()))
  }
}

class MainActivity : TauriActivity() {
  private val reqLocalNetwork = 0xCCF1
  private val reqNotifications = 0xCCF2

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    // 返回键 = 退到桌面而非销毁界面: TauriActivity 默认返回即 finish, 传输中误触
    // 返回会直接"退出应用"; moveTaskToBack 让前台服务继续保活传输(可从最近任务返回)
    onBackPressedDispatcher.addCallback(
      this,
      object : androidx.activity.OnBackPressedCallback(true) {
        override fun handleOnBackPressed() {
          moveTaskToBack(true)
        }
      }
    )
    // Android 15+ 默认 edge-to-edge: WebView 会画到状态栏/导航栏下面。
    // Android WebView 的 env(safe-area-inset-*) 并不可靠(常见为 0),
    // 设备面板/聊天头就会压住状态栏。这里把系统栏 + 刘海 insets 直接加到
    // 内容视图上, 让所有页面从安全区开始; 旋转/分屏时监听器会自动重算。
    val content = findViewById<View>(android.R.id.content)
    if (content != null) {
      ViewCompat.setOnApplyWindowInsetsListener(content) { v, insets ->
        val bars = insets.getInsets(
          WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
        )
        v.setPadding(bars.left, bars.top, bars.right, bars.bottom)
        insets
      }
      ViewCompat.requestApplyInsets(content)
    }
    startLocalService()
    ensureBatteryOptimizationExemption()
    // 运行时权限: 本地网络(仅 Android 17+/API 37 的 LNP) → 通知(Android 13+)。
    // 关键: Android 16 及以下本地网络默认开放, ACCESS_LOCAL_NETWORK 并不是可单独授予的
    // 运行时权限(Android 16 临时用 NEARBY_WIFI_DEVICES 做组门禁)。在这些系统上调用
    // requestPermissions 会被立即判 DENIED, 造成"装完就提示未授权"的误报——实测此时
    // 多播发现/UDP/HTTP 仍全部可用。只有 Android 17 起该权限才真正生效并需要运行时申请。
    // 两个权限分开申请: 同一批申请在部分 ROM 上只会弹第一个框, 第二个直接回 DENIED。
    if (Build.VERSION.SDK_INT >= 37) {
      // 字符串形式: 低版本 compileSdk 下没有该常量也不影响编译
      val localNet = "android.permission.ACCESS_LOCAL_NETWORK"
      if (checkSelfPermission(localNet) != PackageManager.PERMISSION_GRANTED) {
        try {
          requestPermissions(arrayOf(localNet), reqLocalNetwork)
        } catch (_: Throwable) {
          requestNotificationsIfNeeded()
        }
      } else {
        requestNotificationsIfNeeded()
      }
    } else {
      Log.i("CCFlash", "skip ACCESS_LOCAL_NETWORK request: SDK ${Build.VERSION.SDK_INT} < 37 (LNP not enforced)")
      requestNotificationsIfNeeded()
    }
  }

  private fun requestNotificationsIfNeeded() {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
    if (checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED) return
    try {
      requestPermissions(arrayOf(android.Manifest.permission.POST_NOTIFICATIONS), reqNotifications)
    } catch (_: Throwable) {
    }
  }

  override fun onRequestPermissionsResult(
    requestCode: Int,
    permissions: Array<out String>,
    grantResults: IntArray
  ) {
    super.onRequestPermissionsResult(requestCode, permissions, grantResults)
    when (requestCode) {
      reqLocalNetwork -> {
        for (i in permissions.indices) {
          if (permissions[i] == "android.permission.ACCESS_LOCAL_NETWORK" &&
            grantResults.getOrNull(i) != PackageManager.PERMISSION_GRANTED) {
            // Android 17 拒绝后系统会拦掉局域网连接/发现, 界面只会表现为"连不上";
            // 必须明确告知用户去哪里补授权(Toast 长文案会被系统截断, 改用可点"去设置"的弹窗)。
            showLocalNetworkDeniedNotice()
            return
          }
        }
        requestNotificationsIfNeeded()
      }
      reqNotifications -> Unit
    }
  }

  private fun showLocalNetworkDeniedNotice() {
    try {
      AlertDialog.Builder(this)
        .setTitle("需要本地网络权限")
        .setMessage("未授予「本地网络」权限，附近设备发现与电脑连接将不可用。请到系统设置 → 应用 → CC Flash → 权限中开启。")
        .setPositiveButton("去设置") { _, _ ->
          try {
            startActivity(
              Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$packageName"))
            )
          } catch (_: Throwable) {
            Toast.makeText(this, "请在系统设置中为 CC Flash 开启本地网络权限", Toast.LENGTH_LONG).show()
          }
        }
        .setNegativeButton("稍后", null)
        .setOnDismissListener { requestNotificationsIfNeeded() }
        .show()
    } catch (_: Throwable) {
      Toast.makeText(this, "未授予本地网络权限，请在系统设置中为 CC Flash 开启", Toast.LENGTH_LONG).show()
      requestNotificationsIfNeeded()
    }
  }

  /** WebView 创建时注入设备名读取接口: 聊天昵称优先用手机系统里显示的设备名称。 */
  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    try {
      webView.addJavascriptInterface(DeviceNameBridge(), "CCDevice")
    } catch (_: Throwable) {
      // 极少数 WebView 会禁用 JS 接口: 前端会退回到 UA/UA-CH 型号
    }
  }

  private inner class DeviceNameBridge {
    @JavascriptInterface
    fun stopKeepAlive(): Boolean = setRequestedStop(true)

    @JavascriptInterface
    fun startKeepAlive(): Boolean = setRequestedStop(false)

    // Restart only pauses foreground keepalive; cold launch still follows the saved preference.
    @JavascriptInterface
    fun setKeepAlivePaused(paused: Boolean) {
      keepAlivePaused = paused
      syncLocalKeepAlive()
    }

    @JavascriptInterface
    fun getDeviceName(): String {
      try {
        if (Build.VERSION.SDK_INT >= 25) {
          val name = Settings.Global.getString(contentResolver, Settings.Global.DEVICE_NAME)
          if (!name.isNullOrBlank() && !name.equals("unknown", true) && !name.equals("Android", true)) {
            return name.trim()
          }
        }
      } catch (_: Throwable) {
      }
      val maker = Build.MANUFACTURER?.trim().orEmpty()
      val model = Build.MODEL?.trim().orEmpty()
      return when {
        maker.isEmpty() -> model
        model.isEmpty() -> maker
        model.startsWith(maker, ignoreCase = true) -> model
        else -> "$maker $model"
      }
    }
  }

  override fun onResume() {
    super.onResume()
    // 用户显式"停止本机服务"后不再自动拉起保活(下次从界面启动时才清除标记)
    // Android 15+ dataSync 前台服务 6 小时配额耗尽后 onTimeout 会 stopSelf;
    // 回到仍存活的 Activity 时 onCreate 不会再走, 这里补一次拉起, 否则进程
    // 失去前台服务保护后会被 Doze/省电策略冻结, 传输与发现静默中断。
    startLocalService()
  }

  /**
   * 荣耀/华为/小米等系统会在锁屏后冻结后台应用(即使有前台服务): 典型表现是
   * 手机熄屏一段时间后, 桌面端发现不到它、发消息超时。首次启动申请"忽略电池优化";
   * 用户拒绝不影响前台使用, 只提示一次(记录在本地偏好)。
   */
  private fun ensureBatteryOptimizationExemption() {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) return
    try {
      val pm = getSystemService(android.os.PowerManager::class.java) ?: return
      if (pm.isIgnoringBatteryOptimizations(packageName)) return
      val prefs = getSharedPreferences("ccflash", MODE_PRIVATE)
      if (prefs.getBoolean("battery-opt-asked", false)) return
      prefs.edit().putBoolean("battery-opt-asked", true).apply()
      startActivity(
        Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS)
          .setData(android.net.Uri.parse("package:$packageName"))
      )
    } catch (_: Throwable) {
      // 部分厂商没有该设置页或限制直接申请: 保持前台服务 + Wi-Fi/CPU 锁降级运行
    }
  }

  private fun setRequestedStop(stopped: Boolean): Boolean {
    requestedStopInProcess = stopped
    keepAlivePaused = false
    val saved = try {
      servicePreferences().edit().putBoolean(SERVICE_STOPPED, stopped).commit()
    } catch (e: Exception) {
      Log.e("CCFlash", "Error writing local service preference", e)
      false
    }
    if (!saved) Log.e("CCFlash", "Could not persist local service preference (stopped=$stopped)")
    syncLocalKeepAlive()
    return saved
  }

  private fun syncLocalKeepAlive() {
    runOnUiThread {
      try {
        if (keepAlivePaused || serviceStoppedByUser()) {
          stopService(Intent(this, LocalServerService::class.java))
        } else {
          startLocalService()
        }
      } catch (e: Exception) {
        Log.w("CCFlash", "Could not update local service keepalive", e)
      }
    }
  }

  /** 本机 HTTP 服务由 Rust 线程启动; 前台服务只负责让进程在后台不被立即冻结。 */
  private fun startLocalService() {
    if (keepAlivePaused || serviceStoppedByUser()) return
    try {
      val svc = Intent(this, LocalServerService::class.java)
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) startForegroundService(svc) else startService(svc)
    } catch (_: Throwable) {
      // 配额/后台限制等场景: 不崩溃; 用户回到前台时 onResume 会再次尝试
    }
  }
}
