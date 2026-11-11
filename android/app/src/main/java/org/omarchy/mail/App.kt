package org.omarchy.mail

import android.app.Application
import android.app.NotificationChannel
import android.app.NotificationManager
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.Constraints
import androidx.work.NetworkType
import org.omarchy.mail.core.Core
import org.omarchy.mail.core.SecretKeyStore
import java.io.File
import java.util.concurrent.TimeUnit

class App : Application() {
    override fun onCreate() {
        super.onCreate()
        val home = File(filesDir, "omarchy-mail").apply { mkdirs() }
        Core.init(home.absolutePath, SecretKeyStore.load(this))
        // A restore staged in Settings → Backup is applied before anything else.
        runCatching { Core.rawBlocking("restore.apply_pending") }
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(NotificationChannel(CHANNEL_MAIL, "New mail", NotificationManager.IMPORTANCE_DEFAULT))
        manager.createNotificationChannel(NotificationChannel(CHANNEL_REMINDERS, "Event reminders", NotificationManager.IMPORTANCE_HIGH))
        WorkManager.getInstance(this).enqueueUniquePeriodicWork(
            "mail-check",
            ExistingPeriodicWorkPolicy.KEEP,
            PeriodicWorkRequestBuilder<MailCheckWorker>(15, TimeUnit.MINUTES)
                .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
                .build(),
        )
    }

    companion object {
        const val CHANNEL_MAIL = "mail"
        const val CHANNEL_REMINDERS = "reminders"
    }
}
