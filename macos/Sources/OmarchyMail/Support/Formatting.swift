import Foundation

enum Formatting {
    nonisolated(unsafe) private static let isoFractional: ISO8601DateFormatter = {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return formatter
    }()
    nonisolated(unsafe) private static let iso = ISO8601DateFormatter()
    private static let planner: DateFormatter = {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.dateFormat = "yyyy-MM-dd HH:mm"
        return formatter
    }()

    /// Parses RFC 3339 timestamps from the core.
    static func date(_ value: String) -> Date? {
        isoFractional.date(from: value) ?? iso.date(from: value)
    }

    /// Parses the planner's local "YYYY-MM-DD HH:MM" values.
    static func plannerDate(_ value: String) -> Date? { planner.date(from: value) }
    static func plannerText(_ date: Date) -> String { planner.string(from: date) }

    /// Compact list date: time today, weekday this week, otherwise day and month.
    static func listDate(_ value: String) -> String {
        guard let date = date(value) else { return value }
        let calendar = Calendar.current
        if calendar.isDateInToday(date) { return date.formatted(date: .omitted, time: .shortened) }
        if let days = calendar.dateComponents([.day], from: date, to: .now).day, days < 7 {
            return date.formatted(.dateTime.weekday(.abbreviated))
        }
        if calendar.isDate(date, equalTo: .now, toGranularity: .year) {
            return date.formatted(.dateTime.day().month(.abbreviated))
        }
        return date.formatted(date: .numeric, time: .omitted)
    }

    static func fullDate(_ value: String) -> String {
        guard let date = date(value) else { return value }
        return date.formatted(date: .complete, time: .shortened)
    }

    static func dayTime(_ date: Date) -> String {
        date.formatted(.dateTime.weekday(.abbreviated).day().month(.abbreviated).hour().minute())
    }

    static func size(_ bytes: Int64) -> String {
        ByteCountFormatter.string(fromByteCount: bytes, countStyle: .file)
    }

    /// Quick snooze / send-later choices relative to now.
    static func laterChoices(now: Date = .now, includeLaterToday: Bool = true) -> [(String, Date)] {
        let calendar = Calendar.current
        func at(_ day: Date, _ hour: Int) -> Date {
            calendar.date(bySettingHour: hour, minute: 0, second: 0, of: day) ?? day
        }
        let tomorrow = calendar.date(byAdding: .day, value: 1, to: now)!
        var choices: [(String, Date)] = []
        if includeLaterToday, calendar.component(.hour, from: now) < 20 {
            choices.append(("Later today", now.addingTimeInterval(3 * 3600)))
        }
        choices.append(("Tomorrow morning", at(tomorrow, 8)))
        let weekday = calendar.component(.weekday, from: now)
        if ![6, 7, 1].contains(weekday),
           let saturday = calendar.nextDate(after: now, matching: DateComponents(weekday: 7), matchingPolicy: .nextTime) {
            choices.append(("This weekend", at(saturday, 9)))
        }
        if let monday = calendar.nextDate(after: now, matching: DateComponents(weekday: 2), matchingPolicy: .nextTime) {
            choices.append(("Next week", at(monday, 8)))
        }
        return choices
    }
}
