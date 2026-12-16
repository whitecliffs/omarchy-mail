import AppKit
import WebKit

/// Prints a self-contained HTML email via an offscreen, non-persistent
/// WKWebView and AppKit's native print sheet.
@MainActor
final class MessagePrinter: NSObject, WKNavigationDelegate {
    private static var active: [ObjectIdentifier: MessagePrinter] = [:]

    private let hostWindow: NSWindow
    private let webView: WKWebView
    private let printInfo: NSPrintInfo
    private let jobTitle: String
    private let onComplete: (Bool, String?) -> Void
    private var printOperation: NSPrintOperation?
    private var started = false
    private var finished = false

    static func print(
        html: String,
        jobTitle: String,
        onComplete: @escaping (Bool, String?) -> Void = { _, _ in }
    ) {
        let printer = MessagePrinter(jobTitle: jobTitle, onComplete: onComplete)
        active[ObjectIdentifier(printer)] = printer
        printer.load(html: html)
    }

    private static func makePrintInfo() -> NSPrintInfo {
        let info = (NSPrintInfo.shared.copy() as? NSPrintInfo) ?? NSPrintInfo()
        info.horizontalPagination = .fit
        info.verticalPagination = .automatic
        info.isHorizontallyCentered = false
        info.isVerticallyCentered = false
        info.topMargin = 36
        info.bottomMargin = 36
        info.leftMargin = 36
        info.rightMargin = 36
        return info
    }

    private init(jobTitle: String, onComplete: @escaping (Bool, String?) -> Void) {
        let info = Self.makePrintInfo()
        self.printInfo = info
        self.jobTitle = jobTitle
        self.onComplete = onComplete

        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .nonPersistent()
        configuration.defaultWebpagePreferences.allowsContentJavaScript = false

        let printableWidth = max(info.paperSize.width - info.leftMargin - info.rightMargin, 480)
        let printableHeight = max(info.paperSize.height - info.topMargin - info.bottomMargin, 640)
        let frame = NSRect(x: 0, y: 0, width: printableWidth, height: printableHeight)
        let webView = WKWebView(frame: frame, configuration: configuration)
        self.webView = webView

        let window = NSWindow(
            contentRect: NSRect(x: -10_000, y: -10_000, width: frame.width, height: frame.height),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.isReleasedWhenClosed = false
        window.contentView = webView
        self.hostWindow = window

        super.init()
        webView.navigationDelegate = self
    }

    private func load(html: String) {
        webView.loadHTMLString(html, baseURL: nil)
    }

    func webView(
        _ webView: WKWebView,
        decidePolicyFor action: WKNavigationAction,
        decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void
    ) {
        decisionHandler(action.request.url?.scheme == "about" || action.navigationType == .other ? .allow : .cancel)
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        guard !started, !finished else { return }
        started = true

        let operation = webView.printOperation(with: printInfo)
        operation.jobTitle = jobTitle
        operation.showsPrintPanel = true
        operation.showsProgressPanel = true
        // Explicit bounds avoid AppKit's uninitialized print-view frame warning/blank output.
        operation.view?.frame = webView.bounds
        printOperation = operation

        let parent = NSApp?.keyWindow
            ?? NSApp?.mainWindow
            ?? (NSApp?.windows ?? []).first(where: { $0.isVisible && $0 !== hostWindow })
        if let parent {
            operation.runModal(
                for: parent,
                delegate: self,
                didRun: #selector(printDidRun(_:success:contextInfo:)),
                contextInfo: nil
            )
        } else {
            let ok = operation.run()
            finish(success: ok, error: nil)
        }
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        finish(success: false, error: error.localizedDescription)
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        finish(success: false, error: error.localizedDescription)
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        finish(success: false, error: "The print renderer stopped unexpectedly.")
    }

    @objc private func printDidRun(
        _ operation: NSPrintOperation,
        success: Bool,
        contextInfo: UnsafeMutableRawPointer?
    ) {
        finish(success: success, error: nil)
    }

    private func finish(success: Bool, error: String?) {
        guard !finished else { return }
        finished = true
        webView.navigationDelegate = nil
        hostWindow.contentView = nil
        hostWindow.close()
        printOperation = nil
        Self.active.removeValue(forKey: ObjectIdentifier(self))
        onComplete(success, error)
    }
}
