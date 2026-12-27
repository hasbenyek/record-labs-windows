package com.recordlabs.rust

import android.Manifest
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Color
import android.media.AudioAttributes
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.Looper
import android.os.SystemClock
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import android.util.Log
import android.view.KeyEvent
import android.view.View
import android.view.WindowManager
import android.view.inputmethod.EditorInfo
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import com.google.androidgamesdk.GameActivity
import com.google.androidgamesdk.gametextinput.State
import java.io.File
import java.util.UUID
import kotlin.math.roundToInt

class MainActivity : GameActivity() {
    private var audioManager: AudioManager? = null
    private var focusRequest: AudioFocusRequest? = null
    private var noisyReceiverRegistered = false
    private var deviceCallbackRegistered = false
    private val imeSentinel = "\u200B\u200B\u200B\u200B"
    private var lastImeText: String = ""
    private var lastEnterEmitMs: Long = 0L
    private val hookHandler = android.os.Handler(Looper.getMainLooper())
    private var headsetHookClicks = 0
    private val headsetHookDispatch = Runnable {
        val clicks = headsetHookClicks
        headsetHookClicks = 0
        when (clicks) {
            1 -> RustBridge.nativeOnMediaCommand(0)
            2 -> RustBridge.nativeOnMediaCommand(3)
            else -> if (clicks >= 3) RustBridge.nativeOnMediaCommand(4)
        }
    }

    @Volatile
    private var immersiveFullscreen: Boolean = false

    private lateinit var openDocLauncher: ActivityResultLauncher<Array<String>>
    private lateinit var createDocLauncher: ActivityResultLauncher<String>
    private lateinit var openTreeLauncher: ActivityResultLauncher<Uri?>

    private val micPermLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { }

    private val notifPermLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { }

    private val becomingNoisyReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            if (intent?.action == AudioManager.ACTION_AUDIO_BECOMING_NOISY) {
                RustBridge.nativeOnAudioFocusChanged(-4)
            }
        }
    }

    private val audioDeviceCallback = object : AudioDeviceCallback() {
        override fun onAudioDevicesAdded(addedDevices: Array<out AudioDeviceInfo>?) {
            RustBridge.nativeOnAudioRouteChanged()
        }

        override fun onAudioDevicesRemoved(removedDevices: Array<out AudioDeviceInfo>?) {
            RustBridge.nativeOnAudioRouteChanged()
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        installCrashHandler()
        try {
            RustBridge.init(applicationContext)
            RustBridge.pushWindowSizeDp(this)
        } catch (t: Throwable) {
            RustBridge.recordCrashLog("RustBridge.init failed:\n${Log.getStackTraceString(t)}")
            throw t
        }
        RustBridge.onMainActivityCreated(this)

        openDocLauncher = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
            val path = uri?.let { copyUriToImportCache(it) }.orEmpty()
            RustBridge.nativeOnPickerResult(path)
        }
        createDocLauncher = registerForActivityResult(ActivityResultContracts.CreateDocument("*/*")) { uri ->
            if (uri == null) {
                RustBridge.nativeOnPickerResult("")
            } else {
                val stagingDir = File(cacheDir, "saf_export").apply { mkdirs() }
                val stagingFile = File(stagingDir, "${UUID.randomUUID()}.tmp")
                RustBridge.flushStagingFileToUriLater(applicationContext, stagingFile, uri)
                RustBridge.nativeOnPickerResult(stagingFile.absolutePath)
            }
        }
        openTreeLauncher = registerForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri ->
            val path = uri?.let { resolveTreePath(it) }.orEmpty()
            RustBridge.nativeOnPickerResult(path)
        }

        super.onCreate(savedInstanceState)
        volumeControlStream = AudioManager.STREAM_MUSIC

        try {
            WindowCompat.setDecorFitsSystemWindows(window, false)
            window.statusBarColor = Color.TRANSPARENT
            window.navigationBarColor = Color.TRANSPARENT
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                window.isStatusBarContrastEnforced = false
                window.isNavigationBarContrastEnforced = false
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                val attrs = window.attributes
                attrs.layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
                window.attributes = attrs
            } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                val attrs = window.attributes
                attrs.layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
                window.attributes = attrs
            }
            val controller = WindowInsetsControllerCompat(window, window.decorView)
            controller.isAppearanceLightStatusBars = false
            controller.isAppearanceLightNavigationBars = false

            findViewById<View>(android.R.id.content)?.setPadding(0, 0, 0, 0)

            ViewCompat.setOnApplyWindowInsetsListener(window.decorView) { _, insets ->
                try {
                    findViewById<View>(android.R.id.content)?.setPadding(0, 0, 0, 0)
                    val density = resources.displayMetrics.density.coerceAtLeast(1f)
                    val sysBars = insets.getInsets(
                        WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
                    )
                    val ime = insets.getInsets(WindowInsetsCompat.Type.ime())
                    RustBridge.nativeOnSafeInsetsChanged(
                        sysBars.top / density,
                        sysBars.right / density,
                        sysBars.bottom / density,
                        sysBars.left / density,
                        ime.bottom / density
                    )
                } catch (t: Throwable) {
                    Log.w("RecordLabs", "onApplyWindowInsets failed", t)
                }
                insets
            }
            ViewCompat.requestApplyInsets(window.decorView)
        } catch (t: Throwable) {
            Log.w("RecordLabs", "window insets setup failed", t)
        }
        applyPreferredRefreshRate()

        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                RustBridge.dispatchBackPressed()
            }
        })

        try {
            setupAudioObservers()
        } catch (t: Throwable) {
            Log.w("RecordLabs", "setupAudioObservers failed", t)
        }
        try {
            startService(Intent(this, TaskWatchService::class.java))
        } catch (_: Throwable) {
        }
        android.os.Handler(Looper.getMainLooper()).postDelayed({
            if (!isFinishing && !isDestroyed) {
                try {
                    requestStartupPermissions()
                } catch (t: Throwable) {
                    Log.w("RecordLabs", "requestStartupPermissions failed", t)
                }
            }
        }, 1500L)
    }

    private fun installCrashHandler() {
        if (crashHandlerInstalled) return
        crashHandlerInstalled = true
        val previous = Thread.getDefaultUncaughtExceptionHandler()
        Thread.setDefaultUncaughtExceptionHandler { thread, throwable ->
            try {
                RustBridge.recordCrashLog(
                    "Uncaught JVM exception on thread ${thread.name}:\n${Log.getStackTraceString(throwable)}"
                )
            } catch (_: Throwable) {
            }
            previous?.uncaughtException(thread, throwable)
        }
    }

    private fun setupAudioObservers() {
        val am = getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return
        audioManager = am
        focusRequest = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
            .setAudioAttributes(
                AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_MEDIA)
                    .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                    .build()
            )
            .setAcceptsDelayedFocusGain(true)
            .setOnAudioFocusChangeListener { change ->
                RustBridge.nativeOnAudioFocusChanged(change)
            }
            .build()

        if (!deviceCallbackRegistered) {
            am.registerAudioDeviceCallback(audioDeviceCallback, null)
            deviceCallbackRegistered = true
        }
        if (!noisyReceiverRegistered) {
            val filter = IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY)
            ContextCompat.registerReceiver(
                this,
                becomingNoisyReceiver,
                filter,
                ContextCompat.RECEIVER_NOT_EXPORTED
            )
            noisyReceiverRegistered = true
        }
    }

    private fun requestStartupPermissions() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            if (ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS)
                != PackageManager.PERMISSION_GRANTED
            ) {
                notifPermLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
            }
        }
    }

    fun requestRecordAudioPermission() {
        if (!hasRecordAudioPermission(this)) {
            micPermLauncher.launch(Manifest.permission.RECORD_AUDIO)
        }
    }

    fun requestAudioFocus(): Boolean {
        val am = audioManager ?: return false
        val req = focusRequest ?: return false
        return am.requestAudioFocus(req) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED
    }

    fun abandonAudioFocus() {
        val am = audioManager ?: return
        val req = focusRequest ?: return
        am.abandonAudioFocusRequest(req)
    }

    fun resetImeBuffer() {
        val apply = Runnable {
            lastImeText = imeSentinel
            try {
                setTextInputState(State(imeSentinel, imeSentinel.length, imeSentinel.length, -1, -1))
            } catch (_: Throwable) {
            }
        }
        if (Looper.myLooper() == Looper.getMainLooper()) {
            apply.run()
        } else {
            runOnUiThread(apply)
        }
    }

    private fun emitImeEnterDebounced() {
        val now = SystemClock.uptimeMillis()
        if (now - lastEnterEmitMs > 120L) {
            lastEnterEmitMs = now
            RustBridge.nativeOnImeEnter()
        }
    }

    private fun toCodePoints(s: String): IntArray {
        val count = s.codePointCount(0, s.length)
        val out = IntArray(count)
        var i = 0
        var offset = 0
        while (offset < s.length) {
            val cp = s.codePointAt(offset)
            out[i++] = cp
            offset += Character.charCount(cp)
        }
        return out
    }

    override fun stateChanged(newState: State?, dismissed: Boolean) {
        super.stateChanged(newState, dismissed)
        val state = newState ?: return
        val current = state.text ?: ""
        if (current == lastImeText) return

        val oldCps = toCodePoints(lastImeText)
        val newCps = toCodePoints(current)
        val minLen = minOf(oldCps.size, newCps.size)
        var lcp = 0
        while (lcp < minLen && oldCps[lcp] == newCps[lcp]) {
            lcp++
        }

        val deletes = oldCps.size - lcp
        if (deletes > 0) {
            RustBridge.nativeOnImeBackspace(deletes)
        }

        val inserted = if (lcp < newCps.size) {
            val sb = StringBuilder()
            for (i in lcp until newCps.size) {
                val cp = newCps[i]
                if (cp != 0x200B) {
                    sb.appendCodePoint(cp)
                }
            }
            sb.toString()
        } else {
            ""
        }

        if (inserted.isNotEmpty()) {
            if (inserted.contains('\n') || inserted.contains('\r')) {
                val normalized = inserted.replace("\r\n", "\n").replace('\r', '\n')
                val parts = normalized.split('\n')
                for (idx in parts.indices) {
                    val part = parts[idx]
                    if (part.isNotEmpty()) {
                        RustBridge.nativeOnImeCommit(part)
                    }
                    if (idx < parts.lastIndex) {
                        emitImeEnterDebounced()
                    }
                }
            } else {
                RustBridge.nativeOnImeCommit(inserted)
            }
        }

        lastImeText = current
        val composing = state.composingRegionStart >= 0 &&
            state.composingRegionEnd > state.composingRegionStart
        if (!composing && (current.length < 2 || current.length > 64)) {
            resetImeBuffer()
        }
    }

    override fun onEditorAction(actionCode: Int) {
        super.onEditorAction(actionCode)
        when (actionCode) {
            EditorInfo.IME_ACTION_SEARCH,
            EditorInfo.IME_ACTION_DONE,
            EditorInfo.IME_ACTION_GO,
            EditorInfo.IME_ACTION_SEND,
            EditorInfo.IME_ACTION_NEXT,
            EditorInfo.IME_ACTION_UNSPECIFIED -> emitImeEnterDebounced()
        }
    }

    fun launchDocumentPicker(mode: Int, defaultName: String, mime: String) {
        try {
            when (mode) {
                0 -> openDocLauncher.launch(arrayOf(mime.ifBlank { "*/*" }))
                1 -> createDocLauncher.launch(defaultName.ifBlank { "export.bin" })
                2 -> openTreeLauncher.launch(null)
                else -> RustBridge.nativeOnPickerResult("")
            }
        } catch (_: Throwable) {
            RustBridge.nativeOnPickerResult("")
        }
    }

    private fun copyUriToImportCache(uri: Uri): String {
        return try {
            var fileName = "picked_file"
            contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                if (c.moveToFirst()) {
                    val idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (idx >= 0) fileName = c.getString(idx)?.takeIf { it.isNotBlank() } ?: fileName
                }
            }
            val safeName = fileName.replace(Regex("[^A-Za-z0-9._-]"), "_")
            val importDir = File(cacheDir, "saf_import").apply { mkdirs() }
            val outFile = File(importDir, "${System.currentTimeMillis()}_$safeName")
            contentResolver.openInputStream(uri)?.use { input ->
                outFile.outputStream().use { out ->
                    input.copyTo(out)
                }
            }
            if (outFile.isFile && outFile.length() > 0L) outFile.absolutePath else ""
        } catch (_: Throwable) {
            ""
        }
    }

    private fun resolveTreePath(uri: Uri): String {
        return try {
            val docId = DocumentsContract.getTreeDocumentId(uri) ?: return ""
            val parts = docId.split(':', limit = 2)
            if (parts.size == 2 && parts[0].equals("primary", ignoreCase = true)) {
                val base = Environment.getExternalStorageDirectory().absolutePath
                val rel = parts[1].trim('/')
                if (rel.isEmpty()) base else "$base/$rel"
            } else {
                ""
            }
        } catch (_: Throwable) {
            ""
        }
    }

    @Suppress("DEPRECATION")
    private fun applyPreferredRefreshRate() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) return
        try {
            val disp = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                display
            } else {
                windowManager?.defaultDisplay
            } ?: return
            val current = disp.mode ?: return
            val best = disp.supportedModes
                ?.filter {
                    it.physicalWidth == current.physicalWidth &&
                        it.physicalHeight == current.physicalHeight
                }
                ?.maxByOrNull { it.refreshRate }
                ?: current
            val attrs = window.attributes
            if (attrs.preferredDisplayModeId != best.modeId ||
                attrs.preferredRefreshRate != best.refreshRate
            ) {
                attrs.preferredDisplayModeId = best.modeId
                attrs.preferredRefreshRate = best.refreshRate
                window.attributes = attrs
            }
            RustBridge.nativeOnDisplayRefreshRate(best.refreshRate.roundToInt().coerceIn(30, 240))
        } catch (t: Throwable) {
            Log.w("RecordLabs", "applyPreferredRefreshRate failed", t)
        }
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (event.keyCode == KeyEvent.KEYCODE_BACK) {
            if (event.action == KeyEvent.ACTION_DOWN) {
                return true
            }
            if (event.action == KeyEvent.ACTION_UP && !event.isCanceled) {
                RustBridge.dispatchBackPressed()
            }
            return true
        }
        when (event.keyCode) {
            KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE -> {
                if (event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0) {
                    RustBridge.nativeOnMediaCommand(0)
                }
                return true
            }
            KeyEvent.KEYCODE_MEDIA_PLAY -> {
                if (event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0) {
                    RustBridge.nativeOnMediaCommand(1)
                }
                return true
            }
            KeyEvent.KEYCODE_MEDIA_PAUSE -> {
                if (event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0) {
                    RustBridge.nativeOnMediaCommand(2)
                }
                return true
            }
            KeyEvent.KEYCODE_MEDIA_NEXT -> {
                if (event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0) {
                    RustBridge.nativeOnMediaCommand(3)
                }
                return true
            }
            KeyEvent.KEYCODE_MEDIA_PREVIOUS -> {
                if (event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0) {
                    RustBridge.nativeOnMediaCommand(4)
                }
                return true
            }
            KeyEvent.KEYCODE_MEDIA_STOP -> {
                if (event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0) {
                    RustBridge.nativeOnMediaCommand(5)
                }
                return true
            }
            KeyEvent.KEYCODE_HEADSETHOOK -> {
                if (event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0) {
                    headsetHookClicks += 1
                    hookHandler.removeCallbacks(headsetHookDispatch)
                    hookHandler.postDelayed(headsetHookDispatch, 380L)
                }
                return true
            }
        }
        return super.dispatchKeyEvent(event)
    }

    fun setImmersiveFullscreen(enabled: Boolean) {
        immersiveFullscreen = enabled
        val apply = Runnable {
            try {
                val controller = WindowInsetsControllerCompat(window, window.decorView)
                if (enabled) {
                    controller.systemBarsBehavior =
                        WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
                    controller.hide(WindowInsetsCompat.Type.systemBars())
                } else {
                    controller.show(WindowInsetsCompat.Type.systemBars())
                }
                ViewCompat.requestApplyInsets(window.decorView)
            } catch (t: Throwable) {
                Log.w("RecordLabs", "setImmersiveFullscreen failed", t)
            }
        }
        if (Looper.myLooper() == Looper.getMainLooper()) {
            apply.run()
        } else {
            runOnUiThread(apply)
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus && immersiveFullscreen) {
            setImmersiveFullscreen(true)
        }
    }

    override fun onResume() {
        super.onResume()
        RustBridge.onMainActivityResumed(this)
        applyPreferredRefreshRate()
        if (immersiveFullscreen) {
            setImmersiveFullscreen(true)
        }
        try {
            ViewCompat.requestApplyInsets(window.decorView)
        } catch (_: Throwable) {
        }
    }

    override fun onPause() {
        RustBridge.onMainActivityPaused(this)
        super.onPause()
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        RustBridge.pushWindowSizeDp(this)
        try {
            ViewCompat.requestApplyInsets(window.decorView)
        } catch (_: Throwable) {
        }
    }

    override fun onDestroy() {
        hookHandler.removeCallbacks(headsetHookDispatch)
        val otherActive = RustBridge.isOtherActivityActive(this)
        RustBridge.onMainActivityDestroyed(this)
        if (isFinishing && !isChangingConfigurations && !otherActive) {
            RustBridge.handleTaskRemoved(applicationContext, fromServiceTaskRemoved = false)
        }
        if (deviceCallbackRegistered) {
            try {
                audioManager?.unregisterAudioDeviceCallback(audioDeviceCallback)
            } catch (_: Throwable) {
            }
            deviceCallbackRegistered = false
        }
        if (noisyReceiverRegistered) {
            try {
                unregisterReceiver(becomingNoisyReceiver)
            } catch (_: Throwable) {
            }
            noisyReceiverRegistered = false
        }
        super.onDestroy()
    }

    companion object {
        @Volatile
        private var crashHandlerInstalled = false

        fun hasRecordAudioPermission(ctx: Context): Boolean {
            return ContextCompat.checkSelfPermission(ctx, Manifest.permission.RECORD_AUDIO) ==
                PackageManager.PERMISSION_GRANTED
        }
    }
}
