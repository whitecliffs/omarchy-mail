import AppKit
import SwiftUI

/// Observes double-clicks inside the message list without adding a SwiftUI tap
/// gesture to individual rows, which on macOS interferes with List selection.
/// The local event monitor returns every event unchanged, so single-click
/// selection continues to work as normal; only a second click opens the reader
/// window for the row under the pointer.
struct MessageListDoubleClickHandler: NSViewRepresentable {
    let onDoubleClick: @MainActor (Int) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(onDoubleClick: onDoubleClick)
    }

    func makeNSView(context: Context) -> NSView {
        let view = NSView()
        context.coordinator.view = view
        context.coordinator.installMonitor()
        return view
    }

    func updateNSView(_ nsView: NSView, context: Context) {
        context.coordinator.view = nsView
        context.coordinator.onDoubleClick = onDoubleClick
    }

    static func dismantleNSView(_ nsView: NSView, coordinator: Coordinator) {
        coordinator.removeMonitor()
    }

    @MainActor
    final class Coordinator {
        weak var view: NSView?
        var onDoubleClick: @MainActor (Int) -> Void
        private var monitor: Any?

        init(onDoubleClick: @escaping @MainActor (Int) -> Void) {
            self.onDoubleClick = onDoubleClick
        }

        func installMonitor() {
            guard monitor == nil else { return }
            monitor = NSEvent.addLocalMonitorForEvents(matching: .leftMouseDown) { [weak self] event in
                if event.type == .leftMouseDown, event.clickCount == 2 {
                    self?.handle(event)
                }
                return event
            }
        }

        func removeMonitor() {
            if let monitor {
                NSEvent.removeMonitor(monitor)
                self.monitor = nil
            }
        }

        private func handle(_ event: NSEvent) {
            guard let view, let window = view.window, event.window === window else { return }
            let pointInView = view.convert(event.locationInWindow, from: nil)
            guard view.bounds.contains(pointInView) else { return }
            guard let content = window.contentView else { return }
            let pointInContent = content.convert(event.locationInWindow, from: nil)
            guard let hit = content.hitTest(pointInContent) else { return }
            var ancestor: NSView? = hit
            while let current = ancestor {
                if let table = current as? NSTableView {
                    let pointInTable = table.convert(event.locationInWindow, from: nil)
                    let row = table.row(at: pointInTable)
                    if row >= 0 {
                        onDoubleClick(row)
                    }
                    return
                }
                ancestor = current.superview
            }
        }
    }
}
