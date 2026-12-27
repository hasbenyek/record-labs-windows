package com.recordlabs.rust

import android.annotation.SuppressLint
import android.graphics.Color
import android.graphics.Typeface
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.TypedValue
import android.view.Gravity
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.WebResourceRequest
import android.webkit.WebStorage
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.LinearLayout
import android.widget.TextView
import androidx.activity.OnBackPressedCallback
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import org.json.JSONObject
import java.util.concurrent.atomic.AtomicBoolean

class LoginActivity : AppCompatActivity() {
    private lateinit var webView: WebView
    private val delivered = AtomicBoolean(false)
    private val mainHandler = Handler(Looper.getMainLooper())
    private var polling = false

    private fun dp(value: Int): Int {
        return TypedValue.applyDimension(
            TypedValue.COMPLEX_UNIT_DIP,
            value.toFloat(),
            resources.displayMetrics
        ).toInt()
    }

    @SuppressLint("SetJavaScriptEnabled")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        RustBridge.init(applicationContext)
        supportActionBar?.hide()

        WindowCompat.setDecorFitsSystemWindows(window, false)
        val controller = WindowInsetsControllerCompat(window, window.decorView)
        controller.isAppearanceLightStatusBars = false
        controller.isAppearanceLightNavigationBars = false

        val bgDark = Color.rgb(18, 18, 18)
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(bgDark)
            layoutParams = ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT
            )
        }

        ViewCompat.setOnApplyWindowInsetsListener(root) { v, insets ->
            val bars = insets.getInsets(
                WindowInsetsCompat.Type.systemBars() or
                    WindowInsetsCompat.Type.displayCutout() or
                    WindowInsetsCompat.Type.ime()
            )
            v.setPadding(bars.left, bars.top, bars.right, bars.bottom)
            insets
        }

        val topBar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setBackgroundColor(Color.rgb(22, 22, 26))
            setPadding(dp(8), dp(6), dp(16), dp(6))
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                dp(52)
            )
        }

        val backBtn = TextView(this).apply {
            text = "\u2190"
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 20f)
            gravity = Gravity.CENTER
            setPadding(dp(12), dp(6), dp(12), dp(6))
            setOnClickListener {
                deliverAndFinish("", "", "")
            }
        }

        val titleView = TextView(this).apply {
            text = "Sign in to Google"
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 17f)
            setTypeface(null, Typeface.BOLD)
            setPadding(dp(8), 0, 0, 0)
        }

        topBar.addView(backBtn)
        topBar.addView(titleView)

        webView = WebView(this).apply {
            setBackgroundColor(bgDark)
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                0,
                1f
            )
            settings.javaScriptEnabled = true
            settings.domStorageEnabled = true
            settings.databaseEnabled = true
            settings.useWideViewPort = true
            settings.loadWithOverviewMode = true
            settings.setSupportMultipleWindows(false)
            settings.javaScriptCanOpenWindowsAutomatically = true
            val defaultUa = settings.userAgentString.orEmpty()
            val cleanedUa = defaultUa
                .replace("; wv)", ")")
                .replace("; wv;", ";")
                .replace("; wv", "")
                .replace(" wv", "")
            if (cleanedUa.isNotBlank()) {
                settings.userAgentString = cleanedUa
            }
        }

        root.addView(topBar)
        root.addView(webView)
        setContentView(root)

        val cm = CookieManager.getInstance()
        cm.setAcceptCookie(true)
        cm.setAcceptThirdPartyCookies(webView, true)

        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                if (webView.canGoBack()) {
                    webView.goBack()
                } else {
                    deliverAndFinish("", "", "")
                }
            }
        })

        webView.webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(view: WebView?, request: WebResourceRequest?): Boolean {
                return false
            }

            override fun onPageFinished(view: WebView?, url: String?) {
                super.onPageFinished(view, url)
                val u = url ?: return
                if (u.contains("music.youtube.com")) {
                    checkLoginSession()
                }
            }
        }

        webView.clearCache(true)
        try {
            WebStorage.getInstance().deleteAllData()
        } catch (_: Throwable) {
        }
        cm.removeAllCookies {
            cm.flush()
            if (!isFinishing && !isDestroyed) {
                webView.loadUrl(GOOGLE_LOGIN_URL)
            }
        }
    }

    private fun checkLoginSession() {
        if (delivered.get() || polling) return
        val cm = CookieManager.getInstance()
        val cookie = cm.getCookie("https://music.youtube.com").orEmpty()
        if (!cookie.contains("SAPISID=") && !cookie.contains("__Secure-3PAPISID=")) {
            return
        }
        polling = true
        var attempts = 0
        val runner = object : Runnable {
            override fun run() {
                if (delivered.get() || isFinishing || isDestroyed) return
                val expr =
                    "(function(){try{" +
                        "var y=window.ytcfg;" +
                        "var yc=(window.yt&&window.yt.config_)||{};" +
                        "var getCfg=function(k){return (y&&y.get?y.get(k):undefined)||yc[k]||'';};" +
                        "var rawDs=String(getCfg('DATASYNC_ID')||'');" +
                        "var vd=String(getCfg('VISITOR_DATA')||'');" +
                        "var loggedIn=Boolean((y&&y.get?y.get('LOGGED_IN'):false)||yc.LOGGED_IN);" +
                        "return JSON.stringify({loggedIn:loggedIn,vd:vd,ds:rawDs.split('||')[0]||''})" +
                        "}catch(e){return '{}'}})()"
                webView.evaluateJavascript(expr) { rawJson ->
                    if (delivered.get()) return@evaluateJavascript
                    attempts += 1
                    val freshCookie = cm.getCookie("https://music.youtube.com").orEmpty()
                    var vd = ""
                    var ds = ""
                    var loggedIn = false
                    try {
                        val unquoted = JSONObject("{\"v\":$rawJson}").getString("v")
                        val obj = JSONObject(unquoted)
                        loggedIn = obj.optBoolean("loggedIn", false)
                        vd = obj.optString("vd", "").trim()
                        ds = obj.optString("ds", "").trim()
                    } catch (_: Throwable) {
                    }
                    if ((loggedIn && vd.isNotEmpty() && ds.isNotEmpty()) || attempts >= 16) {
                        cm.flush()
                        deliverAndFinish(freshCookie, vd, ds)
                    } else {
                        mainHandler.postDelayed(this, 500L)
                    }
                }
            }
        }
        mainHandler.postDelayed(runner, 350L)
    }

    private fun deliverAndFinish(cookie: String, visitorData: String, dataSyncId: String) {
        if (delivered.compareAndSet(false, true)) {
            RustBridge.nativeOnGoogleLoginComplete(cookie, visitorData, dataSyncId)
            finish()
        }
    }

    override fun onDestroy() {
        mainHandler.removeCallbacksAndMessages(null)
        deliverAndFinish("", "", "")
        try {
            webView.destroy()
        } catch (_: Throwable) {
        }
        super.onDestroy()
    }

    companion object {
        private const val GOOGLE_LOGIN_URL =
            "https://accounts.google.com/ServiceLogin?continue=https%3A%2F%2Fmusic.youtube.com"
    }
}
