package com.recordlabs.rust

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.support.v4.media.MediaBrowserCompat
import android.support.v4.media.MediaDescriptionCompat
import android.support.v4.media.MediaMetadataCompat
import android.support.v4.media.session.MediaSessionCompat
import android.support.v4.media.session.PlaybackStateCompat
import android.view.KeyEvent
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.media.MediaBrowserServiceCompat
import androidx.media.app.NotificationCompat.MediaStyle
import androidx.media.session.MediaButtonReceiver
import org.json.JSONArray
import org.json.JSONObject
import java.lang.ref.WeakReference

class PlaybackService : MediaBrowserServiceCompat() {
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
    private var carClientsConnected: Int = 0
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
        activeInstance = WeakReference(this)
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
                    MediaSessionCompat.FLAG_HANDLES_TRANSPORT_CONTROLS or
                    MediaSessionCompat.FLAG_HANDLES_QUEUE_COMMANDS
            )
            setMediaButtonReceiver(mbPending)
            setCallback(object : MediaSessionCompat.Callback() {
                override fun onPlay() = RustBridge.nativeOnMediaCommand(1)
                override fun onPause() = RustBridge.nativeOnMediaCommand(2)
                override fun onSkipToNext() = RustBridge.nativeOnMediaCommand(3)
                override fun onSkipToPrevious() = RustBridge.nativeOnMediaCommand(4)
                override fun onStop() = RustBridge.nativeOnMediaCommand(5)
                override fun onSeekTo(pos: Long) = RustBridge.nativeOnSeekTo(pos)
                override fun onPlayFromMediaId(mediaId: String?, extras: Bundle?) {
                    if (!mediaId.isNullOrBlank()) {
                        RustBridge.nativeOnCarPlayMediaId(mediaId)
                    }
                }
                override fun onPlayFromSearch(query: String?, extras: Bundle?) {
                    if (!query.isNullOrBlank()) {
                        RustBridge.nativeOnCarPlaySearch(query)
                    } else {
                        RustBridge.nativeOnMediaCommand(1)
                    }
                }
                override fun onSkipToQueueItem(id: Long) {
                    if (id >= 0L) {
                        RustBridge.nativeOnCarSkipQueue(id.toInt())
                    }
                }
                override fun onSetShuffleMode(shuffleMode: Int) {
                    RustBridge.nativeOnCarPlayMediaId("cmd:shuffle:$shuffleMode")
                }
                override fun onSetRepeatMode(repeatMode: Int) {
                    RustBridge.nativeOnCarPlayMediaId("cmd:repeat:$repeatMode")
                }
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
            setQueueTitle("Up Next")
            setPlaybackState(
                PlaybackStateCompat.Builder()
                    .setActions(defaultPlaybackActions())
                    .setState(PlaybackStateCompat.STATE_PAUSED, 0L, 0f)
                    .build()
            )
            isActive = true
        }
        sessionToken = mediaSession.sessionToken
        refreshCarQueueAndNotify(notifyTree = false)
    }

    private fun defaultPlaybackActions(): Long =
        PlaybackStateCompat.ACTION_PLAY or
            PlaybackStateCompat.ACTION_PAUSE or
            PlaybackStateCompat.ACTION_PLAY_PAUSE or
            PlaybackStateCompat.ACTION_SKIP_TO_NEXT or
            PlaybackStateCompat.ACTION_SKIP_TO_PREVIOUS or
            PlaybackStateCompat.ACTION_STOP or
            PlaybackStateCompat.ACTION_SEEK_TO or
            PlaybackStateCompat.ACTION_SKIP_TO_QUEUE_ITEM or
            PlaybackStateCompat.ACTION_PLAY_FROM_MEDIA_ID or
            PlaybackStateCompat.ACTION_PLAY_FROM_SEARCH

    override fun onGetRoot(
        clientPackageName: String,
        clientUid: Int,
        rootHints: Bundle?
    ): BrowserRoot? {
        val cfg = RustBridge.getCarConfig(applicationContext)
        if (!cfg.enabled) {
            return null
        }
        val isAutoClient = clientPackageName.contains("projection.gearhead") ||
            clientPackageName.contains("car") ||
            clientPackageName.contains("automotive")
        if (isAutoClient) {
            carClientsConnected += 1
            try {
                RustBridge.nativeOnCarConnected(1)
            } catch (_: Throwable) {
            }
        }
        val extras = Bundle().apply {
            putBoolean("android.media.browse.CONTENT_STYLE_SUPPORTED", true)
            putInt("android.media.browse.CONTENT_STYLE_BROWSABLE_HINT", 1) // LIST
            putInt("android.media.browse.CONTENT_STYLE_PLAYABLE_HINT", 1) // LIST
        }
        return BrowserRoot(ROOT_ID, extras)
    }

    override fun onLoadChildren(
        parentId: String,
        result: Result<MutableList<MediaBrowserCompat.MediaItem>>
    ) {
        val cfg = RustBridge.getCarConfig(applicationContext)
        if (!cfg.enabled) {
            result.sendResult(mutableListOf())
            return
        }
        val items = mutableListOf<MediaBrowserCompat.MediaItem>()
        val catalogJson = RustBridge.getCarCatalogJson(applicationContext)
        val rootObj = try {
            if (catalogJson.isNotBlank()) JSONObject(catalogJson) else JSONObject()
        } catch (_: Throwable) {
            JSONObject()
        }

        when {
            parentId == ROOT_ID -> {
                if (cfg.showQueue) {
                    items.add(browsableItem(NODE_QUEUE, "Up Next", "Current playback queue"))
                }
                if (cfg.showPlaylists) {
                    items.add(browsableItem(NODE_RECENT, "Recently Played", "Jump back in"))
                }
                items.add(browsableItem(NODE_LIKED, "Liked Songs", "Your favorite tracks"))
                if (cfg.showDownloads) {
                    items.add(browsableItem(NODE_DOWNLOADS, "Downloads", "Available offline"))
                }
                if (cfg.showPlaylists) {
                    items.add(browsableItem(NODE_PLAYLISTS, "Playlists", "Your saved playlists"))
                }
            }
            parentId == NODE_QUEUE && cfg.showQueue -> {
                val arr = rootObj.optJSONArray("queue") ?: JSONArray()
                for (i in 0 until arr.length()) {
                    val t = arr.optJSONObject(i) ?: continue
                    items.add(playableTrackItem("queue:$i", t, cfg.showArtwork))
                }
            }
            parentId == NODE_RECENT && cfg.showPlaylists -> {
                val arr = rootObj.optJSONArray("recent") ?: JSONArray()
                for (i in 0 until arr.length()) {
                    val t = arr.optJSONObject(i) ?: continue
                    val id = t.optString("id")
                    if (id.isNotBlank()) {
                        items.add(playableTrackItem("track:$id", t, cfg.showArtwork))
                    }
                }
            }
            parentId == NODE_LIKED -> {
                val arr = rootObj.optJSONArray("liked") ?: JSONArray()
                if (arr.length() > 0) {
                    items.add(playableActionItem("liked_all", "Play All Liked Songs", "${arr.length()} songs"))
                }
                for (i in 0 until arr.length()) {
                    val t = arr.optJSONObject(i) ?: continue
                    val id = t.optString("id")
                    if (id.isNotBlank()) {
                        items.add(playableTrackItem("track:$id", t, cfg.showArtwork))
                    }
                }
            }
            parentId == NODE_DOWNLOADS && cfg.showDownloads -> {
                val arr = rootObj.optJSONArray("downloads") ?: JSONArray()
                if (arr.length() > 0) {
                    items.add(playableActionItem("downloads_all", "Play All Downloads", "${arr.length()} offline songs"))
                }
                for (i in 0 until arr.length()) {
                    val t = arr.optJSONObject(i) ?: continue
                    val id = t.optString("id")
                    if (id.isNotBlank()) {
                        items.add(playableTrackItem("track:$id", t, cfg.showArtwork))
                    }
                }
            }
            parentId == NODE_PLAYLISTS && cfg.showPlaylists -> {
                val arr = rootObj.optJSONArray("playlists") ?: JSONArray()
                for (i in 0 until arr.length()) {
                    val pl = arr.optJSONObject(i) ?: continue
                    val name = pl.optString("name")
                    if (name.isBlank()) continue
                    val count = pl.optJSONArray("tracks")?.length() ?: pl.optInt("count", 0)
                    items.add(browsableItem("$NODE_PLAYLIST_PREFIX$name", name, "$count songs"))
                }
            }
            parentId.startsWith(NODE_PLAYLIST_PREFIX) && cfg.showPlaylists -> {
                val targetName = parentId.removePrefix(NODE_PLAYLIST_PREFIX)
                val arr = rootObj.optJSONArray("playlists") ?: JSONArray()
                for (i in 0 until arr.length()) {
                    val pl = arr.optJSONObject(i) ?: continue
                    if (pl.optString("name") != targetName) continue
                    val tracks = pl.optJSONArray("tracks") ?: JSONArray()
                    if (tracks.length() > 0) {
                        items.add(
                            playableActionItem(
                                "playlist:$targetName",
                                "Play $targetName",
                                "${tracks.length()} songs"
                            )
                        )
                    }
                    for (j in 0 until tracks.length()) {
                        val t = tracks.optJSONObject(j) ?: continue
                        items.add(playableTrackItem("playlist_track:$targetName:$j", t, cfg.showArtwork))
                    }
                    break
                }
            }
        }
        result.sendResult(items)
    }

    private fun browsableItem(id: String, title: String, subtitle: String): MediaBrowserCompat.MediaItem {
        val desc = MediaDescriptionCompat.Builder()
            .setMediaId(id)
            .setTitle(title)
            .setSubtitle(subtitle)
            .build()
        return MediaBrowserCompat.MediaItem(desc, MediaBrowserCompat.MediaItem.FLAG_BROWSABLE)
    }

    private fun playableActionItem(id: String, title: String, subtitle: String): MediaBrowserCompat.MediaItem {
        val desc = MediaDescriptionCompat.Builder()
            .setMediaId(id)
            .setTitle(title)
            .setSubtitle(subtitle)
            .build()
        return MediaBrowserCompat.MediaItem(desc, MediaBrowserCompat.MediaItem.FLAG_PLAYABLE)
    }

    private fun playableTrackItem(
        mediaId: String,
        obj: JSONObject,
        showArtwork: Boolean
    ): MediaBrowserCompat.MediaItem {
        val builder = MediaDescriptionCompat.Builder()
            .setMediaId(mediaId)
            .setTitle(obj.optString("title").ifBlank { "Unknown track" })
            .setSubtitle(obj.optString("artist"))
        if (showArtwork) {
            val art = obj.optString("artworkUrl")
            if (art.startsWith("http://") || art.startsWith("https://")) {
                builder.setIconUri(Uri.parse(art))
            }
        }
        return MediaBrowserCompat.MediaItem(builder.build(), MediaBrowserCompat.MediaItem.FLAG_PLAYABLE)
    }

    fun refreshCarQueueAndNotify(notifyTree: Boolean = true) {
        hookHandler.post {
            try {
                val cfg = RustBridge.getCarConfig(applicationContext)
                val catalogJson = RustBridge.getCarCatalogJson(applicationContext)
                val rootObj = if (catalogJson.isNotBlank()) JSONObject(catalogJson) else JSONObject()
                val queueArr = if (cfg.showQueue) rootObj.optJSONArray("queue") ?: JSONArray() else JSONArray()
                val qItems = mutableListOf<MediaSessionCompat.QueueItem>()
                for (i in 0 until queueArr.length()) {
                    val t = queueArr.optJSONObject(i) ?: continue
                    val desc = MediaDescriptionCompat.Builder()
                        .setMediaId("queue:$i")
                        .setTitle(t.optString("title").ifBlank { "Track ${i + 1}" })
                        .setSubtitle(t.optString("artist"))
                        .apply {
                            if (cfg.showArtwork) {
                                val art = t.optString("artworkUrl")
                                if (art.startsWith("http://") || art.startsWith("https://")) {
                                    setIconUri(Uri.parse(art))
                                }
                            }
                        }
                        .build()
                    qItems.add(MediaSessionCompat.QueueItem(desc, i.toLong()))
                }
                mediaSession.setQueue(qItems)
                if (notifyTree) {
                    notifyChildrenChanged(ROOT_ID)
                    notifyChildrenChanged(NODE_QUEUE)
                    notifyChildrenChanged(NODE_RECENT)
                    notifyChildrenChanged(NODE_LIKED)
                    notifyChildrenChanged(NODE_DOWNLOADS)
                    notifyChildrenChanged(NODE_PLAYLISTS)
                }
            } catch (_: Throwable) {
            }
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
                if (currentTrackId.isEmpty()) {
                    cachedArtworkId = ""
                    cachedArtworkBitmap = null
                } else if (artBytes != null && artBytes.isNotEmpty() && (currentTrackId != cachedArtworkId || cachedArtworkBitmap == null)) {
                    val decoded = try {
                        BitmapFactory.decodeByteArray(artBytes, 0, artBytes.size)
                    } catch (_: Throwable) {
                        null
                    }
                    if (decoded != null) {
                        cachedArtworkId = currentTrackId
                        cachedArtworkBitmap = decoded
                    }
                } else if (currentTrackId != cachedArtworkId) {
                    cachedArtworkId = currentTrackId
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
            ACTION_CAR_SYNC -> {
                refreshCarQueueAndNotify(notifyTree = true)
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

        mediaSession.setPlaybackState(
            PlaybackStateCompat.Builder()
                .setActions(defaultPlaybackActions())
                .setState(state, currentPositionMs, if (currentIsPlaying) currentSpeed else 0f)
                .build()
        )

        val metaBuilder = MediaMetadataCompat.Builder()
            .putString(MediaMetadataCompat.METADATA_KEY_TITLE, currentTitle)
            .putString(MediaMetadataCompat.METADATA_KEY_ARTIST, currentArtist)
            .putString(MediaMetadataCompat.METADATA_KEY_ALBUM, currentAlbum)
            .putString(MediaMetadataCompat.METADATA_KEY_DISPLAY_TITLE, currentTitle)
            .putString(MediaMetadataCompat.METADATA_KEY_DISPLAY_SUBTITLE, currentArtist)
            .putString(MediaMetadataCompat.METADATA_KEY_DISPLAY_DESCRIPTION, "Record Labs")
            .putLong(MediaMetadataCompat.METADATA_KEY_DURATION, currentDurationMs)
        cachedArtworkBitmap?.let {
            metaBuilder.putBitmap(MediaMetadataCompat.METADATA_KEY_ALBUM_ART, it)
            metaBuilder.putBitmap(MediaMetadataCompat.METADATA_KEY_ART, it)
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
            .setSmallIcon(R.drawable.ic_stat_record_labs)
            .setSubText("Record Labs")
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
                if (carClientsConnected <= 0) {
                    stopSelf()
                }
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
        if (RustBridge.isActivityForeground()) {
            super.onTaskRemoved(rootIntent)
            return
        }
        syncWakeLock(false)
        mediaSession.isActive = false
        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
        isInForeground = false
        stopSelf()
        RustBridge.handleTaskRemoved(applicationContext, fromServiceTaskRemoved = true)
        super.onTaskRemoved(rootIntent)
    }

    override fun onDestroy() {
        if (carClientsConnected > 0) {
            try {
                RustBridge.nativeOnCarConnected(0)
            } catch (_: Throwable) {
            }
        }
        activeInstance = null
        hookHandler.removeCallbacks(headsetHookDispatch)
        syncWakeLock(false)
        mediaSession.release()
        super.onDestroy()
    }

    companion object {
        const val ROOT_ID = "__root__"
        const val NODE_QUEUE = "__queue__"
        const val NODE_RECENT = "__recent__"
        const val NODE_LIKED = "__liked__"
        const val NODE_DOWNLOADS = "__downloads__"
        const val NODE_PLAYLISTS = "__playlists__"
        const val NODE_PLAYLIST_PREFIX = "__playlist__:"

        const val CHANNEL_ID = "record_labs_playback"
        const val NOTIF_ID = 7001
        const val ACTION_UPDATE = "com.recordlabs.rust.action.UPDATE_PLAYBACK"
        const val ACTION_CMD = "com.recordlabs.rust.action.MEDIA_CMD"
        const val ACTION_CAR_SYNC = "com.recordlabs.rust.action.CAR_SYNC"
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

        @Volatile
        private var activeInstance: WeakReference<PlaybackService>? = null

        fun notifyCarStateChanged() {
            activeInstance?.get()?.refreshCarQueueAndNotify(notifyTree = true)
        }
    }
}
