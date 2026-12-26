package com.recordlabs.rust

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.support.v4.media.MediaMetadataCompat
import android.support.v4.media.session.MediaSessionCompat
import android.support.v4.media.session.PlaybackStateCompat
import android.view.KeyEvent
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.media.app.NotificationCompat.MediaStyle
import androidx.media.session.MediaButtonReceiver

class PlaybackService : Service() {
    private lateinit var mediaSession: MediaSessionCompat
    private var wakeLock: PowerManager.WakeLock? = null
    private var currentTrackId: String = ""
    private var currentTitle: String = "Record Labs"
    private var currentArtist: String = ""
    private var currentAlbum: String = ""
    private var currentDurationMs: Long = 0L
    private var currentIsPlaying: Boolean = false
    private var currentPositionMs: Long = 0L
    private var currentSpeed: Float = 1.0f
    private var cachedArtworkId: String = ""
    private var cachedArtworkBitmap: Bitmap? = null
    private var isInForeground: Boolean = false
    private val hookHandler = Handler(Looper.getMainLooper())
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

    private fun handleMediaKeyEvent(event: KeyEvent?): Boolean {
        if (event == null || event.action != KeyEvent.ACTION_DOWN || event.repeatCount != 0) {
            return false
        }
        return when (event.keyCode) {
            KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE -> {
                RustBridge.nativeOnMediaCommand(0)
                true
            }
            KeyEvent.KEYCODE_MEDIA_PLAY -> {
                RustBridge.nativeOnMediaCommand(1)
                true
            }
            KeyEvent.KEYCODE_MEDIA_PAUSE -> {
                RustBridge.nativeOnMediaCommand(2)
                true
            }
            KeyEvent.KEYCODE_MEDIA_NEXT -> {
                RustBridge.nativeOnMediaCommand(3)
                true
            }
            KeyEvent.KEYCODE_MEDIA_PREVIOUS -> {
                RustBridge.nativeOnMediaCommand(4)
                true
            }
            KeyEvent.KEYCODE_MEDIA_STOP -> {
                RustBridge.nativeOnMediaCommand(5)
                true
            }
            KeyEvent.KEYCODE_HEADSETHOOK -> {
                headsetHookClicks += 1
                hookHandler.removeCallbacks(headsetHookDispatch)
                hookHandler.postDelayed(headsetHookDispatch, 380L)
                true
            }
            else -> false
        }
    }

    override fun onCreate() {
        super.onCreate()
        RustBridge.init(applicationContext)
        ensureChannel()

        val pm = getSystemService(Context.POWER_SERVICE) as? PowerManager
        wakeLock = pm?.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "RecordLabs::PlaybackWakeLock")

        val mbIntent = Intent(Intent.ACTION_MEDIA_BUTTON).apply {
            setClass(this@PlaybackService, MediaButtonReceiver::class.java)
        }
        val mbFlags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE
        } else {
            PendingIntent.FLAG_UPDATE_CURRENT
        }
        val mbPending = PendingIntent.getBroadcast(this, 200, mbIntent, mbFlags)

        mediaSession = MediaSessionCompat(this, "RecordLabsMediaSession").apply {
            @Suppress("DEPRECATION")
            setFlags(
                MediaSessionCompat.FLAG_HANDLES_MEDIA_BUTTONS or
                    MediaSessionCompat.FLAG_HANDLES_TRANSPORT_CONTROLS
            )
            setMediaButtonReceiver(mbPending)
            setCallback(object : MediaSessionCompat.Callback() {
                override fun onPlay() = RustBridge.nativeOnMediaCommand(1)
                override fun onPause() = RustBridge.nativeOnMediaCommand(2)
                override fun onSkipToNext() = RustBridge.nativeOnMediaCommand(3)
                override fun onSkipToPrevious() = RustBridge.nativeOnMediaCommand(4)
                override fun onStop() = RustBridge.nativeOnMediaCommand(5)
                override fun onSeekTo(pos: Long) = RustBridge.nativeOnSeekTo(pos)
                override fun onMediaButtonEvent(mediaButtonEvent: Intent): Boolean {
                    val keyEvent: KeyEvent? = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                        mediaButtonEvent.getParcelableExtra(Intent.EXTRA_KEY_EVENT, KeyEvent::class.java)
                    } else {
                        @Suppress("DEPRECATION")
                        mediaButtonEvent.getParcelableExtra(Intent.EXTRA_KEY_EVENT)
                    }
                    if (handleMediaKeyEvent(keyEvent)) return true
                    return super.onMediaButtonEvent(mediaButtonEvent)
                }
            })
            setPlaybackState(
                PlaybackStateCompat.Builder()
                    .setActions(
                        PlaybackStateCompat.ACTION_PLAY or
                            PlaybackStateCompat.ACTION_PAUSE or
                            PlaybackStateCompat.ACTION_PLAY_PAUSE or
                            PlaybackStateCompat.ACTION_SKIP_TO_NEXT or
                            PlaybackStateCompat.ACTION_SKIP_TO_PREVIOUS or
                            PlaybackStateCompat.ACTION_STOP or
                            PlaybackStateCompat.ACTION_SEEK_TO
                    )
                    .setState(PlaybackStateCompat.STATE_PAUSED, 0L, 0f)
                    .build()
            )
            isActive = true
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        MediaButtonReceiver.handleIntent(mediaSession, intent)
        val fromFgs = intent?.getBooleanExtra(EXTRA_FROM_FGS, false) == true
        when (intent?.action) {
            ACTION_UPDATE -> {
                currentTrackId = intent.getStringExtra(EXTRA_ID) ?: ""
                currentTitle = intent.getStringExtra(EXTRA_TITLE)?.takeIf { it.isNotBlank() } ?: "Record Labs"
                currentArtist = intent.getStringExtra(EXTRA_ARTIST) ?: ""
                currentAlbum = intent.getStringExtra(EXTRA_ALBUM) ?: ""
                currentDurationMs = intent.getLongExtra(EXTRA_DURATION_MS, 0L)
                currentIsPlaying = intent.getBooleanExtra(EXTRA_IS_PLAYING, false)
                currentPositionMs = intent.getLongExtra(EXTRA_POSITION_MS, 0L)
                currentSpeed = intent.getFloatExtra(EXTRA_SPEED, 1.0f)
                val artBytes = intent.getByteArrayExtra(EXTRA_ARTWORK)
                if (artBytes != null && currentTrackId != cachedArtworkId) {
                    cachedArtworkId = currentTrackId
                    cachedArtworkBitmap = try {
                        BitmapFactory.decodeByteArray(artBytes, 0, artBytes.size)
                    } catch (_: Throwable) {
                        null
                    }
                } else if (currentTrackId.isEmpty()) {
                    cachedArtworkId = ""
                    cachedArtworkBitmap = null
                }
                syncWakeLock(currentIsPlaying)
                publishSessionAndNotification(fromFgs)
            }
            ACTION_CMD -> {
                val code = intent.getIntExtra(EXTRA_CMD_CODE, -1)
                if (code >= 0) {
                    RustBridge.nativeOnMediaCommand(code)
                }
            }
            else -> publishSessionAndNotification(fromFgs)
        }
        return START_NOT_STICKY
    }

    private fun syncWakeLock(playing: Boolean) {
        val wl = wakeLock ?: return
        try {
            if (playing) {
                if (!wl.isHeld) wl.acquire(6 * 60 * 60 * 1000L)
            } else if (wl.isHeld) {
                wl.release()
            }
        } catch (_: Throwable) {
        }
    }

    private fun publishSessionAndNotification(fromFgs: Boolean = false) {
        val state = if (currentIsPlaying) {
            PlaybackStateCompat.STATE_PLAYING
        } else if (currentTrackId.isNotEmpty()) {
            PlaybackStateCompat.STATE_PAUSED
        } else {
            PlaybackStateCompat.STATE_STOPPED
        }
        val actions = PlaybackStateCompat.ACTION_PLAY or
            PlaybackStateCompat.ACTION_PAUSE or
            PlaybackStateCompat.ACTION_PLAY_PAUSE or
            PlaybackStateCompat.ACTION_SKIP_TO_NEXT or
            PlaybackStateCompat.ACTION_SKIP_TO_PREVIOUS or
            PlaybackStateCompat.ACTION_STOP or
            PlaybackStateCompat.ACTION_SEEK_TO

        mediaSession.setPlaybackState(
            PlaybackStateCompat.Builder()
                .setActions(actions)
                .setState(state, currentPositionMs, if (currentIsPlaying) currentSpeed else 0f)
                .build()
        )

        val metaBuilder = MediaMetadataCompat.Builder()
            .putString(MediaMetadataCompat.METADATA_KEY_TITLE, currentTitle)
            .putString(MediaMetadataCompat.METADATA_KEY_ARTIST, currentArtist)
            .putString(MediaMetadataCompat.METADATA_KEY_ALBUM, currentAlbum)
            .putLong(MediaMetadataCompat.METADATA_KEY_DURATION, currentDurationMs)
        cachedArtworkBitmap?.let {
            metaBuilder.putBitmap(MediaMetadataCompat.METADATA_KEY_ALBUM_ART, it)
        }
        mediaSession.setMetadata(metaBuilder.build())

        val launchIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val contentPending = PendingIntent.getActivity(
            this,
            0,
            launchIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        val prevPending = cmdPending(4, android.R.drawable.ic_media_previous, "Previous")
        val playPausePending = if (currentIsPlaying) {
            cmdPending(2, android.R.drawable.ic_media_pause, "Pause")
        } else {
            cmdPending(1, android.R.drawable.ic_media_play, "Play")
        }
        val nextPending = cmdPending(3, android.R.drawable.ic_media_next, "Next")

        val notification = NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.mipmap.ic_launcher)
            .setContentTitle(currentTitle)
            .setContentText(currentArtist)
            .setLargeIcon(cachedArtworkBitmap)
            .setContentIntent(contentPending)
            .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
            .setOngoing(currentIsPlaying)
            .setOnlyAlertOnce(true)
            .addAction(prevPending)
            .addAction(playPausePending)
            .addAction(nextPending)
            .setStyle(
                MediaStyle()
                    .setMediaSession(mediaSession.sessionToken)
                    .setShowActionsInCompactView(0, 1, 2)
            )
            .build()

        val fgsType = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK
        } else {
            0
        }
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
        if (currentIsPlaying) {
            try {
                ServiceCompat.startForeground(this, NOTIF_ID, notification, fgsType)
                isInForeground = true
            } catch (_: Throwable) {
            }
        } else {
            if (fromFgs && !isInForeground) {
                try {
                    ServiceCompat.startForeground(this, NOTIF_ID, notification, fgsType)
                    isInForeground = true
                } catch (_: Throwable) {
                }
            }
            if (currentTrackId.isEmpty()) {
                if (isInForeground) {
                    try {
                        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
                    } catch (_: Throwable) {
                    }
                    isInForeground = false
                }
                try {
                    nm?.cancel(NOTIF_ID)
                } catch (_: Throwable) {
                }
                stopSelf()
            } else {
                if (isInForeground) {
                    try {
                        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_DETACH)
                    } catch (_: Throwable) {
                    }
                    isInForeground = false
                }
                try {
                    nm?.notify(NOTIF_ID, notification)
                } catch (_: Throwable) {
                }
            }
        }
    }

    private fun cmdPending(code: Int, icon: Int, label: String): NotificationCompat.Action {
        val intent = Intent(this, PlaybackService::class.java).apply {
            action = ACTION_CMD
            putExtra(EXTRA_CMD_CODE, code)
        }
        val pi = PendingIntent.getService(
            this,
            100 + code,
            intent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )
        return NotificationCompat.Action.Builder(icon, label, pi).build()
    }

    private fun ensureChannel() {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
        if (nm.getNotificationChannel(CHANNEL_ID) == null) {
            val ch = NotificationChannel(
                CHANNEL_ID,
                "Music Playback",
                NotificationManager.IMPORTANCE_LOW
            ).apply {
                description = "Background playback controls"
                setShowBadge(false)
            }
            nm.createNotificationChannel(ch)
        }
    }

    override fun onTaskRemoved(rootIntent: Intent?) {
        syncWakeLock(false)
        mediaSession.isActive = false
        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
        isInForeground = false
        stopSelf()
        RustBridge.handleTaskRemoved(applicationContext)
        super.onTaskRemoved(rootIntent)
    }

    override fun onDestroy() {
        hookHandler.removeCallbacks(headsetHookDispatch)
        syncWakeLock(false)
        mediaSession.release()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    companion object {
        const val CHANNEL_ID = "record_labs_playback"
        const val NOTIF_ID = 7001
        const val ACTION_UPDATE = "com.recordlabs.rust.action.UPDATE_PLAYBACK"
        const val ACTION_CMD = "com.recordlabs.rust.action.MEDIA_CMD"
        const val EXTRA_ID = "id"
        const val EXTRA_TITLE = "title"
        const val EXTRA_ARTIST = "artist"
        const val EXTRA_ALBUM = "album"
        const val EXTRA_DURATION_MS = "duration_ms"
        const val EXTRA_IS_PLAYING = "is_playing"
        const val EXTRA_POSITION_MS = "position_ms"
        const val EXTRA_SPEED = "speed"
        const val EXTRA_ARTWORK = "artwork"
        const val EXTRA_CMD_CODE = "cmd_code"
        const val EXTRA_FROM_FGS = "from_fgs"
    }
}
