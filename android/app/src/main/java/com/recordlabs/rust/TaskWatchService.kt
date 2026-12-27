package com.recordlabs.rust

import android.app.Service
import android.content.Intent
import android.os.IBinder

/**
 * Lightweight sentinel service that ensures [onTaskRemoved] runs even when audio playback
 * never started [PlaybackService], so swiping the app out of Recents always stops all
 * background workers and terminates the process cleanly.
 */
class TaskWatchService : Service() {
    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        return START_NOT_STICKY
    }

    override fun onTaskRemoved(rootIntent: Intent?) {
        if (RustBridge.isActivityForeground()) {
            super.onTaskRemoved(rootIntent)
            return
        }
        RustBridge.handleTaskRemoved(applicationContext, fromServiceTaskRemoved = true)
        stopSelf()
        super.onTaskRemoved(rootIntent)
    }

    override fun onBind(intent: Intent?): IBinder? = null
}
