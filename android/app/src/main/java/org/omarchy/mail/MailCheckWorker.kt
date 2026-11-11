package org.omarchy.mail

import android.Manifest
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.work.CoroutineWorker
import androidx.work.WorkerParameters
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import org.omarchy.mail.core.CheckResult
import org.omarchy.mail.core.Core
import org.omarchy.mail.core.PlannerEvent
import org.omarchy.mail.core.WokenMessage
import org.omarchy.mail.core.args
import org.omarchy.mail.ui.MainActivity
import java.time.LocalDateTime
import java.time.format.DateTimeFormatter

/**
 * Android only lets apps check periodically in the background (about every
 * 15 minutes). Each run wakes snoozed mail, checks every Inbox, reminds about
 * upcoming events and posts notifications.
 */
class MailCheckWorker(context: Context, params: WorkerParameters) : CoroutineWorker(context, params) {
    override suspend fun doWork(): Result {
        val prefs = runCatching { Core.raw("preferences.get").jsonObject }.getOrNull()
        val notify = prefs?.get("notifications_enabled")?.jsonPrimitive?.boolean ?: true
        runCatching {
            val woke = Core.get<List<WokenMessage>>("snooze.wake")
            if (notify && woke.isNotEmpty()) {
                Notifier.post(applicationContext, App.CHANNEL_MAIL, 1, woke.first().sender.ifBlank { "Snoozed message" },
                    if (woke.size == 1) woke.first().subject else "${woke.size} snoozed messages are back")
            }
        }
        val result = runCatching { Core.get<CheckResult>("sync.check", args { put("folder", "Inbox") }) }.getOrNull()
        val new = result?.results?.filter { it.newMessages > 0 }.orEmpty()
        if (notify && new.isNotEmpty()) {
            val total = new.sumOf { it.newMessages }
            Notifier.post(applicationContext, App.CHANNEL_MAIL, UnreadBadge.NEW_MAIL_NOTIFICATION, "$total new message${if (total == 1) "" else "s"}",
                new.joinToString(" · ") { "${it.email}: ${it.newMessages}" }, number = inboxUnread())
        }
        runCatching { UnreadBadge.update(applicationContext, inboxUnread()) }
        runCatching { remind(prefs?.get("reminder_minutes")?.jsonPrimitive?.int, notify) }
        runCatching { Core.raw("calendar.sync") }
        return Result.success()
    }

    private suspend fun inboxUnread(): Int =
        runCatching { Core.raw("unread.count", args { put("folder", "Inbox") }).jsonPrimitive.int }.getOrDefault(0)

    private suspend fun remind(lead: Int?, notify: Boolean) {
        if (lead == null || !notify) return
        val format = DateTimeFormatter.ofPattern("yyyy-MM-dd HH:mm")
        val now = LocalDateTime.now()
        // The worker runs about every 15 minutes, so look that far ahead too.
        val horizon = now.plusMinutes(lead.toLong() + 15)
        for (event in Core.get<List<PlannerEvent>>("calendar.events")) {
            if (event.subscription || (event.startsAt.endsWith(" 00:00") && event.endsAt.endsWith(" 00:00"))) continue
            val start = runCatching { LocalDateTime.parse(event.startsAt, format) }.getOrNull() ?: continue
            if (start.isBefore(now.minusMinutes(1)) || start.isAfter(horizon)) continue
            val claimed = Core.raw("reminders.claim", args { put("key", "${event.source}|${event.id}|${event.title}|${event.startsAt}") })
            if (claimed.jsonPrimitive.boolean) {
                Notifier.post(applicationContext, App.CHANNEL_REMINDERS, event.id.toInt(), event.title,
                    "${event.startsAt.takeLast(5)}${if (event.location.isBlank()) "" else " · ${event.location}"}")
            }
        }
    }
}

object Notifier {
    /** [number] is the unread count launchers that badge from notifications show. */
    fun post(context: Context, channel: String, id: Int, title: String, body: String, number: Int = 0) {
        if (ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) return
        val open = PendingIntent.getActivity(context, 0, Intent(context, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        val notification = NotificationCompat.Builder(context, channel)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(title)
            .setContentText(body)
            .setStyle(NotificationCompat.BigTextStyle().bigText(body))
            .setContentIntent(open)
            .setAutoCancel(true)
            .apply { if (number > 0) setNumber(number).setBadgeIconType(NotificationCompat.BADGE_ICON_SMALL) }
            .build()
        NotificationManagerCompat.from(context).notify(id, notification)
    }
}
