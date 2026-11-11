import AppKit
import SwiftUI

/// Holds the composer's native text view so toolbar buttons can format it.
@MainActor
@Observable
final class RichTextController {
    weak var textView: NSTextView?

    /// Content to load once the text view exists.
    enum Pending { case html(String), plain(String) }
    var pending: Pending?

    func applyPending() {
        switch pending {
        case .html(let html): setHTML(html)
        case .plain(let text): setPlain(text)
        case nil: break
        }
        pending = nil
    }

    var attributedText: NSAttributedString {
        textView?.attributedString() ?? NSAttributedString()
    }

    var plainText: String { textView?.string ?? "" }

    func setHTML(_ html: String) {
        guard let textView, let data = html.data(using: .utf8),
              let parsed = try? NSAttributedString(
                  data: data,
                  options: [.documentType: NSAttributedString.DocumentType.html, .characterEncoding: String.Encoding.utf8.rawValue],
                  documentAttributes: nil)
        else { return }
        textView.textStorage?.setAttributedString(Self.normalised(parsed))
    }

    func setPlain(_ text: String) {
        textView?.textStorage?.setAttributedString(NSAttributedString(string: text, attributes: Self.baseAttributes))
    }

    func appendHTML(_ html: String) {
        guard let storage = textView?.textStorage, let data = html.data(using: .utf8),
              let parsed = try? NSAttributedString(
                  data: data,
                  options: [.documentType: NSAttributedString.DocumentType.html, .characterEncoding: String.Encoding.utf8.rawValue],
                  documentAttributes: nil)
        else { return }
        storage.append(Self.normalised(parsed))
        textView?.didChangeText()
    }

    func append(_ text: String) {
        guard let storage = textView?.textStorage else { return }
        storage.append(NSAttributedString(string: text, attributes: Self.baseAttributes))
    }

    static var baseAttributes: [NSAttributedString.Key: Any] {
        [.font: NSFont.systemFont(ofSize: NSFont.systemFontSize), .foregroundColor: NSColor.textColor]
    }

    /// Imported HTML keeps bold/italic/underline/links but uses the system font.
    private static func normalised(_ text: NSAttributedString) -> NSAttributedString {
        let result = NSMutableAttributedString(attributedString: text)
        let range = NSRange(location: 0, length: result.length)
        result.enumerateAttribute(.font, in: range) { value, run, _ in
            let traits = (value as? NSFont).map { NSFontManager.shared.traits(of: $0) } ?? []
            var font = NSFont.systemFont(ofSize: NSFont.systemFontSize)
            if traits.contains(.boldFontMask) { font = NSFontManager.shared.convert(font, toHaveTrait: .boldFontMask) }
            if traits.contains(.italicFontMask) { font = NSFontManager.shared.convert(font, toHaveTrait: .italicFontMask) }
            result.addAttribute(.font, value: font, range: run)
        }
        result.addAttribute(.foregroundColor, value: NSColor.textColor, range: range)
        while result.string.hasSuffix("\n") {
            result.deleteCharacters(in: NSRange(location: result.length - 1, length: 1))
        }
        return result
    }

    // MARK: - Formatting

    func toggle(_ trait: NSFontTraitMask) {
        guard let textView else { return }
        let range = textView.selectedRange()
        let manager = NSFontManager.shared
        if range.length == 0 {
            let font = textView.typingAttributes[.font] as? NSFont ?? NSFont.systemFont(ofSize: NSFont.systemFontSize)
            let has = manager.traits(of: font).contains(trait)
            textView.typingAttributes[.font] = has ? manager.convert(font, toNotHaveTrait: trait) : manager.convert(font, toHaveTrait: trait)
            return
        }
        guard let storage = textView.textStorage, textView.shouldChangeText(in: range, replacementString: nil) else { return }
        var allHave = true
        storage.enumerateAttribute(.font, in: range) { value, _, _ in
            if let font = value as? NSFont, !manager.traits(of: font).contains(trait) { allHave = false }
        }
        storage.beginEditing()
        storage.enumerateAttribute(.font, in: range) { value, run, _ in
            let font = value as? NSFont ?? NSFont.systemFont(ofSize: NSFont.systemFontSize)
            storage.addAttribute(.font, value: allHave ? manager.convert(font, toNotHaveTrait: trait) : manager.convert(font, toHaveTrait: trait), range: run)
        }
        storage.endEditing()
        textView.didChangeText()
    }

    func toggleUnderline() {
        guard let textView else { return }
        let range = textView.selectedRange()
        if range.length == 0 {
            let on = (textView.typingAttributes[.underlineStyle] as? Int ?? 0) != 0
            textView.typingAttributes[.underlineStyle] = on ? 0 : NSUnderlineStyle.single.rawValue
            return
        }
        guard let storage = textView.textStorage, textView.shouldChangeText(in: range, replacementString: nil) else { return }
        let on = (storage.attribute(.underlineStyle, at: range.location, effectiveRange: nil) as? Int ?? 0) != 0
        if on { storage.removeAttribute(.underlineStyle, range: range) }
        else { storage.addAttribute(.underlineStyle, value: NSUnderlineStyle.single.rawValue, range: range) }
        textView.didChangeText()
    }

    /// Links the selected text. Only http(s) and mailto links are allowed.
    func link(_ address: String) -> Bool {
        guard let textView, let url = URL(string: address.trimmingCharacters(in: .whitespaces)),
              ["http", "https", "mailto"].contains(url.scheme?.lowercased() ?? "") else { return false }
        var range = textView.selectedRange()
        guard let storage = textView.textStorage else { return false }
        if range.length == 0 {
            let text = NSAttributedString(string: address, attributes: Self.baseAttributes)
            storage.insert(text, at: range.location)
            range = NSRange(location: range.location, length: text.length)
        }
        storage.addAttribute(.link, value: url, range: range)
        textView.didChangeText()
        return true
    }

    /// Adds or removes "• " at the start of each selected line.
    func toggleBullets() {
        guard let textView, let storage = textView.textStorage else { return }
        let text = storage.string as NSString
        let lines = text.lineRange(for: textView.selectedRange())
        var starts: [Int] = []
        text.enumerateSubstrings(in: lines, options: [.byLines, .substringNotRequired]) { _, range, _, _ in starts.append(range.location) }
        let allBulleted = starts.allSatisfy { text.length >= $0 + 2 && text.substring(with: NSRange(location: $0, length: 2)) == "• " }
        storage.beginEditing()
        for start in starts.reversed() {
            if allBulleted { storage.deleteCharacters(in: NSRange(location: start, length: 2)) }
            else { storage.insert(NSAttributedString(string: "• ", attributes: Self.baseAttributes), at: start) }
        }
        storage.endEditing()
        textView.didChangeText()
    }

    // MARK: - HTML

    /// Simple, predictable HTML for the formatting the editor offers.
    var html: String {
        let text = attributedText
        var output = ""
        text.enumerateAttributes(in: NSRange(location: 0, length: text.length)) { attributes, range, _ in
            var segment = (text.string as NSString).substring(with: range)
                .replacingOccurrences(of: "&", with: "&amp;")
                .replacingOccurrences(of: "<", with: "&lt;")
                .replacingOccurrences(of: ">", with: "&gt;")
                .replacingOccurrences(of: "\n", with: "<br>")
            let traits = (attributes[.font] as? NSFont).map { NSFontManager.shared.traits(of: $0) } ?? []
            if (attributes[.underlineStyle] as? Int ?? 0) != 0 { segment = "<u>\(segment)</u>" }
            if traits.contains(.italicFontMask) { segment = "<i>\(segment)</i>" }
            if traits.contains(.boldFontMask) { segment = "<b>\(segment)</b>" }
            if let link = (attributes[.link] as? URL)?.absoluteString ?? attributes[.link] as? String {
                let escaped = link.replacingOccurrences(of: "\"", with: "%22")
                segment = "<a href=\"\(escaped)\">\(segment)</a>"
            }
            output += segment
        }
        return "<div>\(output)</div>"
    }
}

/// A native rich text view (NSTextView) for the composer.
struct RichTextEditor: NSViewRepresentable {
    let controller: RichTextController
    let onChange: () -> Void

    func makeCoordinator() -> Coordinator { Coordinator(onChange: onChange) }

    func makeNSView(context: Context) -> NSScrollView {
        let scroll = NSTextView.scrollableTextView()
        guard let textView = scroll.documentView as? NSTextView else { return scroll }
        textView.isRichText = true
        textView.allowsUndo = true
        textView.importsGraphics = false
        textView.isAutomaticLinkDetectionEnabled = true
        textView.drawsBackground = false
        textView.font = NSFont.systemFont(ofSize: NSFont.systemFontSize)
        textView.typingAttributes = RichTextController.baseAttributes
        textView.textContainerInset = NSSize(width: 8, height: 10)
        textView.delegate = context.coordinator
        scroll.drawsBackground = false
        scroll.autohidesScrollers = true
        scroll.scrollerStyle = .overlay
        controller.textView = textView
        controller.applyPending()
        return scroll
    }

    func updateNSView(_ view: NSScrollView, context: Context) {
        context.coordinator.onChange = onChange
    }

    final class Coordinator: NSObject, NSTextViewDelegate {
        var onChange: () -> Void
        init(onChange: @escaping () -> Void) { self.onChange = onChange }
        func textDidChange(_ notification: Notification) { onChange() }
    }
}
