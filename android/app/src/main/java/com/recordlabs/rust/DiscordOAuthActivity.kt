package com.recordlabs.rust

import android.app.Activity
import android.content.Intent
import android.os.Bundle

class DiscordOAuthActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        handleIntent(intent)
    }

    override fun onNewIntent(intent: Intent?) {
        super.onNewIntent(intent)
        handleIntent(intent)
    }

    private fun handleIntent(intent: Intent?) {
        RustBridge.init(applicationContext)
        val uri = intent?.data
        val code = uri?.getQueryParameter("code").orEmpty()
        val state = uri?.getQueryParameter("state").orEmpty()
        val error = uri?.getQueryParameter("error").orEmpty()
        val errorDescription = uri?.getQueryParameter("error_description").orEmpty()

        RustBridge.nativeOnDiscordOAuthCallback(code, state, error, errorDescription)

        val returnIntent = Intent(this, MainActivity::class.java).apply {
            addFlags(
                Intent.FLAG_ACTIVITY_REORDER_TO_FRONT or
                    Intent.FLAG_ACTIVITY_SINGLE_TOP or
                    Intent.FLAG_ACTIVITY_CLEAR_TOP
            )
        }
        try {
            startActivity(returnIntent)
        } catch (_: Throwable) {
        }
        finish()
    }
}
