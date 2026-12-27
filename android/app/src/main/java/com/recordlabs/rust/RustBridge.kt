package com.recordlabs.rust

import android.app.ActivityManager
import android.app.NotificationManager
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.net.Uri
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.Process
import android.os.SystemClock
import android.provider.Settings
import android.util.Log
import android.view.HapticFeedbackConstants
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import java.io.File
import java.lang.ref.WeakReference
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import kotlin.system.exitProcess

object RustBridge {
    init {
        System.loadLibrary("record_labs_android")
    }

    @Volatile
    private var appContext: Context? = null

    @Volatile
    private var mainActivityRef: WeakReference<MainActivity>? = null

    @Volatile
    private var multicastLock: WifiManager.MulticastLock? = null

    private val mainHandler = Handler(Looper.getMainLooper())
    private val ioExecutor = Executors.newCachedThreadPool()
    private val taskRemovalHandled = AtomicBoolean(false)
    private val activityResumed = AtomicBoolean(false)
    private val lastActivityResumeUptimeMs = AtomicLong(0L)
    private val lastBackDispatchMs = AtomicLong(0L)

    fun dispatchBackPressed() {
        val now = SystemClock.uptimeMillis()
        val prev = lastBackDispatchMs.get()
        if (now - prev < 120L) return
        if (lastBackDispatchMs.compareAndSet(prev, now)) {
            nativeOnBackPressed()
        }
    }

    fun resetTaskRemovalGuard() {
        taskRemovalHandled.set(false)
    }

    fun onMainActivityCreated(activity: MainActivity) {
        mainActivityRef = WeakReference(activity)
        activityResumed.set(true)
        lastActivityResumeUptimeMs.set(SystemClock.uptimeMillis())
        taskRemovalHandled.set(false)
    }

    fun onMainActivityResumed(activity: MainActivity) {
        mainActivityRef = WeakReference(activity)
        activityResumed.set(true)
        lastActivityResumeUptimeMs.set(SystemClock.uptimeMillis())
        taskRemovalHandled.set(false)
    }

    fun onMainActivityPaused(activity: MainActivity) {
        if (mainActivityRef?.get() === activity) {
            activityResumed.set(false)
        }
    }

    fun onMainActivityDestroyed(activity: MainActivity) {
        if (mainActivityRef?.get() === activity) {
            activityResumed.set(false)
            mainActivityRef = null
        }
    }

    fun isActivityForeground(): Boolean {
        if (activityResumed.get()) return true
        val elapsed = SystemClock.uptimeMillis() - lastActivityResumeUptimeMs.get()
        if (lastActivityResumeUptimeMs.get() > 0L && elapsed in 0L..2500L) return true
        val act = mainActivityRef?.get()
        return act != null && !act.isFinishing && !act.isDestroyed && act.hasWindowFocus()
    }

    fun isOtherActivityActive(activity: MainActivity): Boolean {
        val act = mainActivityRef?.get()
        return act != null && act !== activity && !act.isFinishing && !act.isDestroyed
    }

    fun handleTaskRemoved(ctx: Context, fromServiceTaskRemoved: Boolean = true) {
        if (fromServiceTaskRemoved && isActivityForeground()) {
            Log.i("RecordLabs", "Ignoring stale onTaskRemoved while MainActivity is foreground")
            return
        }
        if (!taskRemovalHandled.compareAndSet(false, true)) return
        try {
            nativeOnTaskRemoved()
        } catch (_: Throwable) {
        }
        try {
            setMulticastLock(false)
        } catch (_: Throwable) {
        }
        try {
            mainActivityRef?.get()?.abandonAudioFocus()
        } catch (_: Throwable) {
        }
        try {
            ctx.stopService(Intent(ctx, TaskWatchService::class.java))
        } catch (_: Throwable) {
        }
        try {
            ctx.stopService(Intent(ctx, PlaybackService::class.java))
        } catch (_: Throwable) {
        }
        try {
            val nm = ctx.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
            nm?.cancel(PlaybackService.NOTIF_ID)
        } catch (_: Throwable) {
        }
        mainHandler.post {
            try {
                val act = mainActivityRef?.get()
                if (act != null && !act.isFinishing && !act.isDestroyed) {
                    act.finishAndRemoveTask()
                }
            } catch (_: Throwable) {
            }
        }
        Thread {
            try {
                Thread.sleep(220L)
            } catch (_: InterruptedException) {
            }
            if (fromServiceTaskRemoved && isActivityForeground()) {
                Log.i("RecordLabs", "Aborting delayed task-removed kill: MainActivity is foreground")
                taskRemovalHandled.set(false)
                return@Thread
            }
            try {
                Process.killProcess(Process.myPid())
            } catch (_: Throwable) {
            }
            exitProcess(0)
        }.apply {
            isDaemon = true
            start()
        }
    }

    fun init(context: Context) {
        val appCtx = context.applicationContext
        appContext = appCtx
        nativeInitBridge(
            appCtx.filesDir.absolutePath,
            appCtx.cacheDir.absolutePath
        )
        pushWindowSizeDp(appCtx)
        pushHardwareProfile(appCtx)
    }

    fun pushHardwareProfile(context: Context) {
        try {
            val am = context.getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager
            val mi = ActivityManager.MemoryInfo()
            am?.getMemoryInfo(mi)
            val totalRamMb = if (mi.totalMem > 0L) (mi.totalMem / (1024L * 1024L)).toInt() else 0
            val isLowRam = if (am?.isLowRamDevice == true) 1 else 0
            val cpuCores = Runtime.getRuntime().availableProcessors().coerceAtLeast(1)
            val mediaPerfClass = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                Build.VERSION.MEDIA_PERFORMANCE_CLASS
            } else {
                0
            }
            val socModel = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                Build.SOC_MODEL.orEmpty()
            } else {
                ""
            }
            val abi = Build.SUPPORTED_ABIS.firstOrNull().orEmpty()
            val socInfo = listOf(
                socModel,
                Build.HARDWARE.orEmpty(),
                Build.BOARD.orEmpty(),
                Build.PRODUCT.orEmpty(),
                Build.MODEL.orEmpty(),
                abi,
            ).filter { it.isNotBlank() }.joinToString(" ")
            nativeOnHardwareProfile(totalRamMb, cpuCores, isLowRam, mediaPerfClass, socInfo)
        } catch (_: Throwable) {
        }
    }

    fun pushWindowSizeDp(context: Context) {
        try {
            val dm = context.resources.displayMetrics
            val density = dm.density.coerceAtLeast(1f)
            nativeOnWindowSizeDp(dm.widthPixels / density, dm.heightPixels / density)
        } catch (_: Throwable) {
        }
    }

    fun setMainActivity(activity: MainActivity) {
        mainActivityRef = WeakReference(activity)
    }

    fun context(): Context? = appContext

    fun mainActivity(): MainActivity? = mainActivityRef?.get()

    @JvmStatic external fun nativeInitBridge(dataDir: String, cacheDir: String)
    @JvmStatic external fun nativeOnWindowSizeDp(widthDp: Float, heightDp: Float)
    @JvmStatic external fun nativeOnSafeInsetsChanged(top: Float, right: Float, bottom: Float, left: Float, imeBottom: Float)
    @JvmStatic external fun nativeOnMediaCommand(code: Int)
    @JvmStatic external fun nativeOnSeekTo(posMs: Long)
    @JvmStatic external fun nativeOnAudioFocusChanged(code: Int)
    @JvmStatic external fun nativeOnAudioRouteChanged()
    @JvmStatic external fun nativeOnTaskRemoved()
    @JvmStatic external fun nativeOnBackPressed()
    @JvmStatic external fun nativeOnDisplayRefreshRate(hz: Int)
    @JvmStatic external fun nativeOnHardwareProfile(
        totalRamMb: Int,
        cpuCores: Int,
        isLowRam: Int,
        mediaPerfClass: Int,
        socInfo: String,
    )
    @JvmStatic external fun nativeOnQrScanned(code: String)
    @JvmStatic external fun nativeOnGoogleLoginComplete(cookie: String, visitorData: String, dataSyncId: String)
    @JvmStatic external fun nativeOnDiscordOAuthCallback(code: String, state: String, error: String, errorDescription: String)
    @JvmStatic external fun nativeOnPickerResult(path: String)
    @JvmStatic external fun nativeOnImeCommit(text: String)
    @JvmStatic external fun nativeOnImeBackspace(count: Int)
    @JvmStatic external fun nativeOnImeEnter()
    @JvmStatic external fun nativeOnCarPlayMediaId(mediaId: String)
    @JvmStatic external fun nativeOnCarPlaySearch(query: String)
    @JvmStatic external fun nativeOnCarSkipQueue(index: Int)
    @JvmStatic external fun nativeOnCarConnected(connected: Int)

    @JvmStatic
    fun resetImeBuffer() {
        mainHandler.post {
            mainActivityRef?.get()?.resetImeBuffer()
        }
    }

    @JvmStatic
    fun setImmersiveFullscreen(enabled: Boolean) {
        mainHandler.post {
            mainActivityRef?.get()?.setImmersiveFullscreen(enabled)
        }
    }

    @JvmStatic
    fun getDeviceName(): String {
        val m = Build.MANUFACTURER?.trim().orEmpty()
        val model = Build.MODEL?.trim().orEmpty()
        return when {
            model.isEmpty() -> "Android Device"
            m.isEmpty() || model.startsWith(m, ignoreCase = true) -> model
            else -> "$m $model"
        }
    }

    @JvmStatic
    fun updatePlaybackState(
        id: String,
        title: String,
        artist: String,
        album: String,
        durationMs: Long,
        isPlaying: Boolean,
        positionMs: Long,
        speed: Float,
        artworkBytes: ByteArray?
    ) {
        val ctx = appContext ?: return
        if (isPlaying) {
            mainActivityRef?.get()?.requestAudioFocus()
        }
        val intent = Intent(ctx, PlaybackService::class.java).apply {
            action = PlaybackService.ACTION_UPDATE
            putExtra(PlaybackService.EXTRA_ID, id)
            putExtra(PlaybackService.EXTRA_TITLE, title)
            putExtra(PlaybackService.EXTRA_ARTIST, artist)
            putExtra(PlaybackService.EXTRA_ALBUM, album)
            putExtra(PlaybackService.EXTRA_DURATION_MS, durationMs)
            putExtra(PlaybackService.EXTRA_IS_PLAYING, isPlaying)
            putExtra(PlaybackService.EXTRA_POSITION_MS, positionMs)
            putExtra(PlaybackService.EXTRA_SPEED, speed)
            putExtra(PlaybackService.EXTRA_FROM_FGS, isPlaying)
            if (artworkBytes != null && artworkBytes.size <= 1_500_000) {
                putExtra(PlaybackService.EXTRA_ARTWORK, artworkBytes)
            }
        }
        try {
            if (isPlaying) {
                ContextCompat.startForegroundService(ctx, intent)
            } else {
                ctx.startService(intent)
            }
        } catch (_: Throwable) {
        }
    }

    @JvmStatic
    fun launchGoogleLogin() {
        val ctx = mainActivityRef?.get() ?: appContext ?: return
        mainHandler.post {
            val intent = Intent(ctx, LoginActivity::class.java).apply {
                if (ctx !is MainActivity) addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            try {
                ctx.startActivity(intent)
            } catch (_: Throwable) {
                nativeOnGoogleLoginComplete("", "", "")
            }
        }
    }

    @JvmStatic
    fun launchQrScanner() {
        val ctx = mainActivityRef?.get() ?: appContext ?: return
        mainHandler.post {
            val intent = Intent(ctx, QrScannerActivity::class.java).apply {
                if (ctx !is MainActivity) addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            try {
                ctx.startActivity(intent)
            } catch (_: Throwable) {
            }
        }
    }

    @JvmStatic
    fun launchDiscordOAuth(url: String): Boolean {
        val ctx = mainActivityRef?.get() ?: appContext ?: return false
        return try {
            val intent = Intent(Intent.ACTION_VIEW, Uri.parse(url)).apply {
                addFlags(Intent.FLAG_ACTIVITY_NO_HISTORY)
                if (ctx !is MainActivity) addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            ctx.startActivity(intent)
            true
        } catch (_: Throwable) {
            false
        }
    }

    @JvmStatic
    fun openExternalUrl(url: String) {
        val ctx = mainActivityRef?.get() ?: appContext ?: return
        mainHandler.post {
            try {
                val intent = Intent(Intent.ACTION_VIEW, Uri.parse(url)).apply {
                    if (ctx !is MainActivity) addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                ctx.startActivity(intent)
            } catch (_: Throwable) {
            }
        }
    }

    @JvmStatic
    fun setMulticastLock(active: Boolean) {
        val ctx = appContext ?: return
        try {
            if (active) {
                if (multicastLock == null) {
                    val wm = ctx.getSystemService(Context.WIFI_SERVICE) as? WifiManager
                    multicastLock = wm?.createMulticastLock("RecordLabsConnect")?.apply {
                        setReferenceCounted(false)
                    }
                }
                if (multicastLock?.isHeld == false) {
                    multicastLock?.acquire()
                }
            } else {
                if (multicastLock?.isHeld == true) {
                    multicastLock?.release()
                }
            }
        } catch (_: Throwable) {
        }
    }

    @JvmStatic
    fun launchGoogleHumSearch(): Boolean {
        val ctx = appContext ?: return false
        return try {
            val candidates = listOf(
                Intent("com.google.android.googlequicksearchbox.MUSIC_SEARCH"),
                Intent(android.speech.RecognizerIntent.ACTION_RECOGNIZE_SPEECH).apply {
                    putExtra(
                        android.speech.RecognizerIntent.EXTRA_LANGUAGE_MODEL,
                        android.speech.RecognizerIntent.LANGUAGE_MODEL_FREE_FORM
                    )
                },
                Intent(Intent.ACTION_VIEW, Uri.parse("https://www.google.com/search?q=hum+to+search"))
            )
            for (intent in candidates) {
                intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                try {
                    ctx.startActivity(intent)
                    return true
                } catch (_: Throwable) {
                }
            }
            false
        } catch (_: Throwable) {
            false
        }
    }

    @JvmStatic
    fun moveTaskToBack() {
        mainHandler.post {
            mainActivityRef?.get()?.moveTaskToBack(true)
        }
    }

    @JvmStatic
    fun triggerHaptic() {
        mainHandler.post {
            val view = mainActivityRef?.get()?.window?.decorView
            view?.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
        }
    }

    @JvmStatic
    fun setClipboardText(text: String) {
        val ctx = appContext ?: return
        mainHandler.post {
            try {
                val cm = ctx.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                cm?.setPrimaryClip(ClipData.newPlainText("Record Labs", text))
            } catch (_: Throwable) {
            }
        }
    }

    @JvmStatic
    fun getClipboardText(): String? {
        val ctx = appContext ?: return null
        return try {
            val cm = ctx.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
            cm?.primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(ctx)?.toString()
        } catch (_: Throwable) {
            null
        }
    }

    @JvmStatic
    fun pickDocument(mode: Int, defaultName: String, mime: String) {
        val act = mainActivityRef?.get()
        if (act == null) {
            nativeOnPickerResult("")
            return
        }
        mainHandler.post {
            act.launchDocumentPicker(mode, defaultName, mime)
        }
    }

    fun flushStagingFileToUriLater(ctx: Context, stagingFile: File, targetUri: Uri) {
        ioExecutor.execute {
            val deadline = System.currentTimeMillis() + 30_000L
            var lastLen = -1L
            var stableSince = 0L
            while (System.currentTimeMillis() < deadline) {
                val len = if (stagingFile.isFile) stagingFile.length() else -1L
                if (len > 0L) {
                    if (len == lastLen) {
                        if (System.currentTimeMillis() - stableSince >= 300L) {
                            try {
                                ctx.contentResolver.openOutputStream(targetUri, "wt")?.use { out ->
                                    stagingFile.inputStream().use { input ->
                                        input.copyTo(out)
                                    }
                                }
                                stagingFile.delete()
                            } catch (_: Throwable) {
                            }
                            return@execute
                        }
                    } else {
                        lastLen = len
                        stableSince = System.currentTimeMillis()
                    }
                }
                try {
                    Thread.sleep(100L)
                } catch (_: InterruptedException) {
                    return@execute
                }
            }
        }
    }

    @JvmStatic
    fun captureMicPcm(durationMs: Int): FloatArray? {
        val act = mainActivityRef?.get()
        val ctx = appContext ?: act ?: return null
        if (!MainActivity.hasRecordAudioPermission(ctx)) {
            mainHandler.post { act?.requestRecordAudioPermission() }
            return null
        }
        val sampleRate = 16_000
        val targetSamples = (durationMs.coerceIn(500, 12_000) * sampleRate) / 1000
        val minBuf = AudioRecord.getMinBufferSize(
            sampleRate,
            AudioFormat.CHANNEL_IN_MONO,
            AudioFormat.ENCODING_PCM_FLOAT
        ).coerceAtLeast(4096)
        val rec = try {
            AudioRecord(
                MediaRecorder.AudioSource.MIC,
                sampleRate,
                AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_FLOAT,
                minBuf * 2
            )
        } catch (_: SecurityException) {
            return null
        } catch (_: Throwable) {
            return null
        }
        if (rec.state != AudioRecord.STATE_INITIALIZED) {
            rec.release()
            return null
        }
        return try {
            val out = FloatArray(targetSamples)
            var offset = 0
            rec.startRecording()
            val deadline = System.currentTimeMillis() + durationMs.toLong() + 1_500L
            while (offset < targetSamples && System.currentTimeMillis() < deadline) {
                val read = rec.read(
                    out,
                    offset,
                    (targetSamples - offset).coerceAtMost(1024),
                    AudioRecord.READ_BLOCKING
                )
                if (read > 0) {
                    offset += read
                } else {
                    break
                }
            }
            rec.stop()
            if (offset == targetSamples) out else out.copyOf(offset)
        } catch (_: Throwable) {
            null
        } finally {
            try {
                rec.release()
            } catch (_: Throwable) {
            }
        }
    }

    @JvmStatic
    fun startVideoDecoder(
        url: String,
        ua: String,
        maxW: Int,
        maxH: Int,
        baseMs: Long,
        startMs: Long,
        seekKeyframe: Boolean,
        targetFps: Int,
        loop: Boolean
    ): Long = VideoFrameDecoder.start(url, ua, maxW, maxH, baseMs, startMs, seekKeyframe, targetFps, loop)

    @JvmStatic
    fun pollVideoFrame(handle: Long): ByteArray? = VideoFrameDecoder.pollFrame(handle)

    @JvmStatic
    fun seekVideoDecoder(handle: Long, ms: Long) = VideoFrameDecoder.seek(handle, ms)

    @JvmStatic
    fun setVideoDecoderPaused(handle: Long, paused: Boolean) = VideoFrameDecoder.setPaused(handle, paused)

    @JvmStatic
    fun isVideoDecoderEof(handle: Long): Boolean = VideoFrameDecoder.isEof(handle)

    @JvmStatic
    fun stopVideoDecoder(handle: Long) = VideoFrameDecoder.stop(handle)

    @JvmStatic
    fun recordCrashLog(message: String) {
        val report = buildString {
            appendLine("=== Record Labs Android Crash ===")
            appendLine("TimeMs: ${System.currentTimeMillis()}")
            appendLine("Device: ${Build.MANUFACTURER} ${Build.MODEL} (${Build.DEVICE})")
            appendLine("Android: ${Build.VERSION.RELEASE} (SDK ${Build.VERSION.SDK_INT})")
            appendLine("ABIs: ${Build.SUPPORTED_ABIS.joinToString(",")}")
            appendLine("Version: ${BuildConfig_versionName()}")
            appendLine()
            appendLine(message)
        }
        Log.e("RecordLabs/Crash", report)
        val ctx = appContext ?: mainActivityRef?.get()?.applicationContext ?: return
        try {
            File(ctx.filesDir, "last_crash.txt").writeText(report)
        } catch (_: Throwable) {
        }
        try {
            ctx.getExternalFilesDir(null)?.let { dir ->
                dir.mkdirs()
                File(dir, "last_crash.txt").writeText(report)
            }
        } catch (_: Throwable) {
        }
    }

    private fun BuildConfig_versionName(): String {
        return try {
            val ctx = appContext ?: return "3.0.0"
            @Suppress("DEPRECATION")
            val pi = ctx.packageManager.getPackageInfo(ctx.packageName, 0)
            "${pi.versionName ?: "3.0.0"} (${pi.longVersionCode})"
        } catch (_: Throwable) {
            "3.0.0"
        }
    }

    @JvmStatic
    fun updateCarCatalog(
        catalogJson: String,
        enabled: Boolean,
        showDownloads: Boolean,
        showPlaylists: Boolean,
        showQueue: Boolean,
        showArtwork: Boolean
    ) {
        val ctx = appContext ?: mainActivityRef?.get()?.applicationContext ?: return
        carCatalogCache = catalogJson
        carConfigCache = CarConfig(enabled, showDownloads, showPlaylists, showQueue, showArtwork)
        ioExecutor.execute {
            try {
                File(ctx.filesDir, "car_catalog.json").writeText(catalogJson)
                ctx.getSharedPreferences(CAR_PREFS, Context.MODE_PRIVATE)
                    .edit()
                    .putBoolean("enabled", enabled)
                    .putBoolean("showDownloads", showDownloads)
                    .putBoolean("showPlaylists", showPlaylists)
                    .putBoolean("showQueue", showQueue)
                    .putBoolean("showArtwork", showArtwork)
                    .apply()
            } catch (_: Throwable) {
            }
        }
        PlaybackService.notifyCarStateChanged()
    }

    data class CarConfig(
        val enabled: Boolean = true,
        val showDownloads: Boolean = true,
        val showPlaylists: Boolean = true,
        val showQueue: Boolean = true,
        val showArtwork: Boolean = true,
    )

    private const val CAR_PREFS = "record_labs_car"

    @Volatile
    private var carCatalogCache: String? = null

    @Volatile
    private var carConfigCache: CarConfig? = null

    fun getCarCatalogJson(ctx: Context): String {
        carCatalogCache?.let { return it }
        val loaded = try {
            val f = File(ctx.filesDir, "car_catalog.json")
            if (f.isFile) f.readText() else ""
        } catch (_: Throwable) {
            ""
        }
        carCatalogCache = loaded
        return loaded
    }

    fun getCarConfig(ctx: Context): CarConfig {
        carConfigCache?.let { return it }
        val sp = ctx.getSharedPreferences(CAR_PREFS, Context.MODE_PRIVATE)
        val cfg = CarConfig(
            enabled = sp.getBoolean("enabled", true),
            showDownloads = sp.getBoolean("showDownloads", true),
            showPlaylists = sp.getBoolean("showPlaylists", true),
            showQueue = sp.getBoolean("showQueue", true),
            showArtwork = sp.getBoolean("showArtwork", true),
        )
        carConfigCache = cfg
        return cfg
    }

    @JvmStatic
    fun installApk(path: String) {
        val ctx = mainActivityRef?.get() ?: appContext ?: return
        val file = File(path)
        if (!file.isFile) return
        mainHandler.post {
            try {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
                    !ctx.packageManager.canRequestPackageInstalls()
                ) {
                    val permIntent = Intent(
                        Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.parse("package:${ctx.packageName}")
                    ).apply {
                        addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    }
                    ctx.startActivity(permIntent)
                    return@post
                }
                val uri = FileProvider.getUriForFile(ctx, "${ctx.packageName}.fileprovider", file)
                val intent = Intent(Intent.ACTION_VIEW).apply {
                    setDataAndType(uri, "application/vnd.android.package-archive")
                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                ctx.startActivity(intent)
            } catch (_: Throwable) {
            }
        }
    }
}
