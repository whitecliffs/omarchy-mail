package org.omarchy.mail.ui

import java.time.DayOfWeek
import java.time.Instant
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.OffsetDateTime
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.time.temporal.ChronoUnit
import java.time.temporal.TemporalAdjusters

object Format {
    private val zone get() = ZoneId.systemDefault()
    val planner: DateTimeFormatter = DateTimeFormatter.ofPattern("yyyy-MM-dd HH:mm")

    fun instant(value: String): Instant? = runCatching { OffsetDateTime.parse(value).toInstant() }.getOrNull()

    /** Time today, weekday this week, otherwise day and month. */
    fun listDate(value: String): String {
        val at = instant(value)?.atZone(zone) ?: return value
        val today = LocalDate.now(zone)
        return when {
            at.toLocalDate() == today -> at.format(DateTimeFormatter.ofPattern("HH:mm"))
            ChronoUnit.DAYS.between(at.toLocalDate(), today) < 7 -> at.format(DateTimeFormatter.ofPattern("EEE"))
            at.year == today.year -> at.format(DateTimeFormatter.ofPattern("d MMM"))
            else -> at.format(DateTimeFormatter.ofLocalizedDate(FormatStyle.SHORT))
        }
    }

    fun fullDate(value: String): String =
        instant(value)?.atZone(zone)?.format(DateTimeFormatter.ofPattern("EEE d MMM yyyy, HH:mm")) ?: value

    fun dayTime(at: Instant): String = at.atZone(zone).format(DateTimeFormatter.ofPattern("EEE d MMM, HH:mm"))

    fun size(bytes: Long): String = when {
        bytes < 1024 -> "$bytes B"
        bytes < 1024 * 1024 -> "%.1f KB".format(bytes / 1024.0)
        else -> "%.1f MB".format(bytes / 1048576.0)
    }

    fun plannerDate(value: String): LocalDateTime? = runCatching { LocalDateTime.parse(value, planner) }.getOrNull()

    /** Quick snooze / send-later choices. */
    fun laterChoices(includeLaterToday: Boolean = true): List<Pair<String, Instant>> {
        val now = LocalDateTime.now(zone)
        val list = mutableListOf<Pair<String, Instant>>()
        if (includeLaterToday && now.hour < 20) list += "Later today" to now.plusHours(3).atZone(zone).toInstant()
        list += "Tomorrow morning" to now.toLocalDate().plusDays(1).atTime(8, 0).atZone(zone).toInstant()
        if (now.dayOfWeek !in listOf(DayOfWeek.FRIDAY, DayOfWeek.SATURDAY, DayOfWeek.SUNDAY)) {
            list += "This weekend" to now.toLocalDate().with(TemporalAdjusters.next(DayOfWeek.SATURDAY)).atTime(9, 0).atZone(zone).toInstant()
        }
        list += "Next week" to now.toLocalDate().with(TemporalAdjusters.next(DayOfWeek.MONDAY)).atTime(8, 0).atZone(zone).toInstant()
        return list
    }
}
