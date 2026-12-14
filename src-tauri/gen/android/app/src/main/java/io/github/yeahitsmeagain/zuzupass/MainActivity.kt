package io.github.yeahitsmeagain.zuzupass

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.view.WindowManager
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import android.webkit.JavascriptInterface
import android.webkit.WebView
import android.widget.RemoteViews
import androidx.activity.OnBackPressedCallback
import androidx.activity.enableEdgeToEdge
import androidx.core.app.ActivityCompat
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat

class MainActivity : TauriActivity() {
  private var webView: WebView? = null
  private var pendingNotifTitle: String? = null
  private var pendingNotifText: String? = null

  // Notification "Close ticket" action lands here: cancel the ongoing
  // notification and tell the web app to discard the active ticket.
  private val closeTicketReceiver =
      object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
          hideTicketNotificationInternal()
          this@MainActivity.webView?.evaluateJavascript(TICKET_CLOSED_JS, null)
        }
      }

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    // Forward hardware back to the web app instead of finishing, so the
    // JS screen machine gets first say (navigate back within the app, or
    // cancel an in-progress camera scan). Only when JS does not consume
    // the event (Home screen) do we re-dispatch it to the default exit.
    // TauriActivity sets handleBackNavigation=false, so WryActivity
    // registers no competing back callback.
    onBackPressedDispatcher.addCallback(
      this,
      object : OnBackPressedCallback(true) {
        override fun handleOnBackPressed() {
          val view = this@MainActivity.webView
          if (view == null) {
            finishViaDispatcher()
            return
          }
          view.evaluateJavascript(MainActivity.HARDWARE_BACK_JS) { result ->
            if (result != "\"handled\"") {
              this@MainActivity.runOnUiThread { finishViaDispatcher() }
            }
          }
        }

        private fun finishViaDispatcher() {
          isEnabled = false
          this@MainActivity.onBackPressedDispatcher.onBackPressed()
          isEnabled = true
        }
      },
    )
    ContextCompat.registerReceiver(
      this,
      closeTicketReceiver,
      IntentFilter(ACTION_CLOSE_TICKET),
      ContextCompat.RECEIVER_NOT_EXPORTED,
    )
  }

  override fun onDestroy() {
    try {
      unregisterReceiver(closeTicketReceiver)
    } catch (_: IllegalArgumentException) {
      // Not registered (onCreate failed before registering).
    }
    super.onDestroy()
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    setIntent(intent)
    if (intent.getBooleanExtra(EXTRA_OPEN_TICKET, false)) {
      dispatchOpenTicket()
    }
  }

  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    this.webView = webView
    webView.addJavascriptInterface(TicketBridge(), JS_BRIDGE_NAME)
    // Cold start from the ticket notification: the web app registers
    // its open-ticket listener during bundle load, so dispatch on a
    // short delay (best effort; warm starts go through onNewIntent).
    if (intent?.getBooleanExtra(EXTRA_OPEN_TICKET, false) == true) {
      webView.postDelayed({ dispatchOpenTicket() }, 1500)
    }
  }

  private fun dispatchOpenTicket() {
    webView?.evaluateJavascript(OPEN_TICKET_JS, null)
  }

  // JS bridge used by the ticket screen: fullscreen presentation and
  // the ongoing ticket notification. Calls arrive on a binder thread,
  // so everything hops to the UI thread here.
  inner class TicketBridge {
    @JavascriptInterface
    fun setTicketFullscreen(on: Boolean) {
      runOnUiThread { applyTicketFullscreen(on) }
    }

    @JavascriptInterface
    fun showTicketNotification(title: String, text: String): String {
      val latch = CountDownLatch(1)
      var out = "error:timeout" // latch countDown/await gives visibility
      runOnUiThread {
        out =
          try {
            showTicketNotificationInternal(title, text)
          } catch (e: Throwable) {
            "error:" + e.javaClass.simpleName + ":" + (e.message ?: "")
          }
        latch.countDown()
      }
      latch.await(5, TimeUnit.SECONDS)
      return out
    }

    @JavascriptInterface
    fun hideTicketNotification() {
      runOnUiThread { hideTicketNotificationInternal() }
    }
  }

  private fun applyTicketFullscreen(on: Boolean) {
    val w = window
    val controller = WindowInsetsControllerCompat(w, w.decorView)
    if (on) {
      w.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
      val lp = w.attributes
      lp.screenBrightness = 1.0f
      w.attributes = lp
      controller.hide(WindowInsetsCompat.Type.systemBars())
      controller.systemBarsBehavior =
        WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
    } else {
      w.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
      val lp = w.attributes
      lp.screenBrightness = -1.0f
      w.attributes = lp
      controller.show(WindowInsetsCompat.Type.systemBars())
    }
  }

  override fun onRequestPermissionsResult(
    requestCode: Int,
    permissions: Array<out String>,
    grantResults: IntArray,
  ) {
    super.onRequestPermissionsResult(requestCode, permissions, grantResults)
    if (requestCode == 7331) {
      val granted =
        grantResults.isNotEmpty() && grantResults[0] == PackageManager.PERMISSION_GRANTED
      val t = pendingNotifTitle
      val x = pendingNotifText
      pendingNotifTitle = null
      pendingNotifText = null
      if (granted && t != null) {
        try {
          postTicketNotification(t, x ?: "")
        } catch (_: Throwable) {
          // Repost is best-effort; next ticket creation retries.
        }
      }
    }
  }

  private fun showTicketNotificationInternal(title: String, text: String): String {
    ensureTicketChannel()
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
      val granted =
        ActivityCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) ==
          PackageManager.PERMISSION_GRANTED
      if (!granted) {
        pendingNotifTitle = title
        pendingNotifText = text
        ActivityCompat.requestPermissions(
          this,
          arrayOf(Manifest.permission.POST_NOTIFICATIONS),
          7331,
        )
        return "permission-requested"
      }
    }
    return postTicketNotification(title, text)
  }

  private fun postTicketNotification(title: String, text: String): String {
    val openIntent =
        Intent(this, MainActivity::class.java).apply {
          flags =
            Intent.FLAG_ACTIVITY_NEW_TASK or
              Intent.FLAG_ACTIVITY_CLEAR_TOP or
              Intent.FLAG_ACTIVITY_SINGLE_TOP
          putExtra(EXTRA_OPEN_TICKET, true)
        }
    val openPi =
        PendingIntent.getActivity(
          this,
          7301,
          openIntent,
          PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
    val closeIntent = Intent(ACTION_CLOSE_TICKET).setPackage(packageName)
    val closePi =
        PendingIntent.getBroadcast(
          this,
          7302,
          closeIntent,
          PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
    // Collapsed custom content puts a visible Close button on the
    // notification itself (Kav-style); the expanded view keeps the
    // standard action below. Tap anywhere else opens the ticket.
    val collapsed =
        RemoteViews(packageName, R.layout.notification_ticket).apply {
          setTextViewText(R.id.notif_title, title.ifBlank { "ZuzuPass ticket" })
          setTextViewText(R.id.notif_text, text)
          setOnClickPendingIntent(R.id.notif_close, closePi)
        }
    val notification =
        NotificationCompat.Builder(this, CHANNEL_ID)
          .setSmallIcon(R.mipmap.ic_launcher_foreground)
          .setContentTitle(title.ifBlank { "ZuzuPass ticket" })
          .setContentText(text)
          .setOngoing(true)
          .setOnlyAlertOnce(true)
          .setCategory(NotificationCompat.CATEGORY_TRANSPORT)
          .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
          .setContentIntent(openPi)
          .setCustomContentView(collapsed)
          .setStyle(NotificationCompat.DecoratedCustomViewStyle())
          .addAction(0, "Close ticket", closePi)
          .build()
    return try {
      getSystemService(NotificationManager::class.java).notify(NOTIF_ID, notification)
      "posted"
    } catch (e: Throwable) {
      // Custom-layout inflation can fail on some OEMs; fall back to a
      // plain ongoing notification (expanded-view Close action still
      // present) rather than no notification at all.
      val plain =
        NotificationCompat.Builder(this, CHANNEL_ID)
          .setSmallIcon(R.mipmap.ic_launcher_foreground)
          .setContentTitle(title.ifBlank { "ZuzuPass ticket" })
          .setContentText(text)
          .setOngoing(true)
          .setOnlyAlertOnce(true)
          .setCategory(NotificationCompat.CATEGORY_TRANSPORT)
          .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
          .setContentIntent(openPi)
          .addAction(0, "Close ticket", closePi)
          .build()
      getSystemService(NotificationManager::class.java).notify(NOTIF_ID, plain)
      "posted-plain:" + e.javaClass.simpleName
    }
  }

  private fun hideTicketNotificationInternal() {
    getSystemService(NotificationManager::class.java).cancel(NOTIF_ID)
  }

  private fun ensureTicketChannel() {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
      val nm = getSystemService(NotificationManager::class.java)
      if (nm.getNotificationChannel(CHANNEL_ID) == null) {
        nm.createNotificationChannel(
          NotificationChannel(CHANNEL_ID, "Active ticket", NotificationManager.IMPORTANCE_LOW)
        )
      }
    }
  }

  companion object {
    private const val JS_BRIDGE_NAME = "ZuzuPassNative"
    private const val CHANNEL_ID = "ticket_active"
    private const val NOTIF_ID = 7300
    private const val EXTRA_OPEN_TICKET = "open_ticket"
    private const val ACTION_CLOSE_TICKET =
      "io.github.yeahitsmeagain.zuzupass.CLOSE_TICKET"

    // Dispatches a cancelable event; JS preventDefault()s when it handles
    // the press, which makes dispatchEvent return false -> "handled".
    private const val HARDWARE_BACK_JS =
      "(function(){var e=new CustomEvent('zuzupass:hardware-back',{cancelable:true});" +
        "return window.dispatchEvent(e)?'unhandled':'handled';})()"

    private const val OPEN_TICKET_JS =
      "(function(){window.dispatchEvent(new CustomEvent('zuzupass:open-ticket'));})()"

    private const val TICKET_CLOSED_JS =
      "(function(){window.dispatchEvent(new CustomEvent('zuzupass:ticket-closed'));})()"
  }
}
