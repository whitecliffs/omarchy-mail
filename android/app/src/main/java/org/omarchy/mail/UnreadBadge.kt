package org.omarchy.mail

import android.content.Context
import android.net.Uri
import android.os.Bundle
import androidx.core.app.NotificationManagerCompat
import org.omarchy.mail.ui.MainActivity

/**
 * The unread Inbox count on the launcher icon.
 *
 * Honor and Huawei launchers take the number directly through their badge
 * provider. Other launchers (Samsung, Pixel, …) badge the icon from the app's
 * notifications instead: new-mail notifications carry the count via
 * setNumber, and they are cleared once nothing is left unread.
 */
object UnreadBadge {
    /** Notification id of the "N new messages" summary posted by the worker. */
    const val NEW_MAIL_NOTIFICATION = 2
    /** Notification id of the newest-message notice posted while the app runs. */
    const val APP_MAIL_NOTIFICATION = 3

    private val providers = listOf(
        "content://com.hihonor.android.launcher.settings/badge/",
        "content://com.huawei.android.launcher.settings/badge/",
    )

    @Volatile var lastCount: Int = 0
        private set

    fun update(context: Context, count: Int) {
        lastCount = count
        val extras = Bundle().apply {
            putString("package", context.packageName)
            putString("class", MainActivity::class.java.name)
            putInt("badgenumber", count)
        }
        for (uri in providers) {
            runCatching { context.contentResolver.call(Uri.parse(uri), "change_badge", null, extras) }
        }
        if (count == 0) {
            val manager = NotificationManagerCompat.from(context)
            runCatching { manager.cancel(NEW_MAIL_NOTIFICATION); manager.cancel(APP_MAIL_NOTIFICATION) }
        }
    }
}
