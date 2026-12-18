// One human review window per process, for the synthetic discussion trial.
// Compile with swiftc -parse-as-library. The supervisor starts it outside
// the model sandbox and owns every Pair command; this program only asks.
//
// Standard input is one JSON object: stage is brief, question, reply or
// result, text is the line under review, and reply and result also carry
// the question. Standard output is the exact approved line with no newline,
// or nothing after Stop, Esc or closing the window (both exit 0). An invalid
// request exits 2 and an internal failure 1. This program prints no errors.
import AppKit

struct Request: Equatable {
    enum Stage: String { case brief, question, reply, result }
    let stage: Stage
    let text: String
    let question: String?
}

enum Rules {
    static let limit = 360
    // Room for every byte as a six-byte JSON escape, twice over.
    static let inputLimit = 16 * 1024

    static func printable(_ text: String) -> Bool {
        text.utf8.allSatisfy { (0x20...0x7E).contains($0) }
    }

    // One line of printable ASCII, 1 to 360 bytes, no space at either end.
    static func acceptable(_ text: String) -> Bool {
        let bytes = text.utf8
        return (1...limit).contains(bytes.count) && printable(text)
            && bytes.first != 0x20 && bytes.last != 0x20
    }

    static func parse(_ data: Data) -> Request? {
        // Valid requests are ASCII throughout, so other encodings stop here.
        guard data.count <= inputLimit,
              data.allSatisfy({ (0x20...0x7E).contains($0) || $0 == 0x09 || $0 == 0x0A || $0 == 0x0D }),
              let fields = try? JSONSerialization.jsonObject(with: data) as? [String: String],
              let stage = fields["stage"].flatMap(Request.Stage.init(rawValue:)),
              let text = fields["text"], acceptable(text)
        else { return nil }
        let question = fields["question"]
        switch stage {
        case .brief, .question:
            guard fields.count == 2 else { return nil }
        case .reply, .result:
            guard fields.count == 3, let question, acceptable(question) else { return nil }
        }
        return Request(stage: stage, text: text, question: question)
    }
}

// Everything the window says. Text from the request appears only inside the
// text boxes, never in a label, a title or a button.
struct Wording {
    let heading: String
    let shown: String?
    let subject: String
    let action: String
    let help: String

    static let title = "Pair · Local trial"
    static let trial = "Both sides run on this Mac. Use made-up examples only."
    static let stop = "Stop"

    init(_ stage: Request.Stage) {
        switch stage {
        case .brief:
            heading = "Starter · What would you like to ask?"
            shown = nil
            subject = "Your brief"
            action = "Draft question"
            help = "A local model will draft a question. You can edit it before sharing."
        case .question:
            heading = "Starter · Review your question"
            shown = nil
            subject = "Question for the guest"
            action = "Send question"
            help = "Check the draft. Only the question below will go to the guest."
        case .reply:
            heading = "Guest · Review your reply"
            shown = "Question from the starter · Untrusted text"
            subject = "Your reply"
            action = "Send reply"
            help = "Check the draft for mistakes. Stop to end the trial without replying."
        case .result:
            heading = "Starter · Your exchange is complete"
            shown = "Your question"
            subject = "Reply from the guest · Untrusted text"
            action = "Done"
            help = "Both clients have closed. This is your last look at the exchange."
        }
    }
}

// A plain text box: no rich text, links, images, drops, lookups or rewriting.
final class PlainTextView: NSTextView, NSLayoutManagerDelegate {
    override var readablePasteboardTypes: [NSPasteboard.PasteboardType] { [.string] }
    override var acceptableDragTypes: [NSPasteboard.PasteboardType] { [] }
    override func quickLook(with event: NSEvent) {}

    // Layout squeezes spaces at the end of a row into no width at all. Laid
    // out as ordinary glyphs, each space keeps its cell and wraps like a letter.
    func layoutManager(_ layoutManager: NSLayoutManager, shouldGenerateGlyphs glyphs: UnsafePointer<CGGlyph>,
                       properties: UnsafePointer<NSLayoutManager.GlyphProperty>, characterIndexes: UnsafePointer<Int>,
                       font: NSFont, forGlyphRange range: NSRange) -> Int {
        let firm = UnsafeBufferPointer(start: properties, count: range.length).map { $0.subtracting(.elastic) }
        layoutManager.setGlyphs(glyphs, properties: firm, characterIndexes: characterIndexes, font: font, forGlyphRange: range)
        return range.length
    }

    static func boxed(_ text: String, editable: Bool) -> (NSScrollView, PlainTextView) {
        let scroll = NSScrollView(frame: NSRect(x: 0, y: 0, width: 680, height: 120))
        scroll.borderType = .bezelBorder
        scroll.hasVerticalScroller = true
        scroll.hasHorizontalScroller = false
        scroll.autohidesScrollers = false

        let view = PlainTextView(usingTextLayoutManager: false)
        view.frame = NSRect(origin: .zero, size: scroll.contentSize)
        view.minSize = NSSize(width: 0, height: scroll.contentSize.height)
        view.maxSize = NSSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude)
        view.isVerticallyResizable = true
        view.isHorizontallyResizable = false
        view.autoresizingMask = [.width]
        view.textContainerInset = NSSize(width: 6, height: 6)
        view.textContainer?.widthTracksTextView = true
        view.textContainer?.containerSize = NSSize(width: scroll.contentSize.width, height: CGFloat.greatestFiniteMagnitude)

        view.isRichText = false
        view.importsGraphics = false
        view.allowsImageEditing = false
        view.isFieldEditor = false
        view.usesFontPanel = false
        view.usesRuler = false
        view.usesFindBar = false
        view.usesInspectorBar = false
        view.displaysLinkToolTips = false
        view.linkTextAttributes = [:]
        view.isAutomaticLinkDetectionEnabled = false
        view.isAutomaticDataDetectionEnabled = false
        view.isAutomaticQuoteSubstitutionEnabled = false
        view.isAutomaticDashSubstitutionEnabled = false
        view.isAutomaticTextReplacementEnabled = false
        view.isAutomaticSpellingCorrectionEnabled = false
        view.isAutomaticTextCompletionEnabled = false
        view.isContinuousSpellCheckingEnabled = false
        view.isGrammarCheckingEnabled = false
        view.smartInsertDeleteEnabled = false
        view.allowsCharacterPickerTouchBarItem = false
        view.writingToolsBehavior = .none
        view.inlinePredictionType = .no
        view.mathExpressionCompletionType = .no
        view.unregisterDraggedTypes()

        // Wrap ordinary prose at words. With a long message, use the
        // full grid so even a sequence of wide words fits in the box.
        view.layoutManager?.delegate = view
        let style = NSMutableParagraphStyle()
        style.lineBreakMode = wrapping(text)
        let attributes: [NSAttributedString.Key: Any] = [
            .font: NSFont.monospacedSystemFont(ofSize: 13, weight: .regular),
            .foregroundColor: NSColor.textColor,
            .paragraphStyle: style,
            .ligature: 0,
        ]
        view.defaultParagraphStyle = style
        view.typingAttributes = attributes
        view.string = text
        view.textStorage?.setAttributes(attributes, range: NSRange(location: 0, length: (text as NSString).length))
        view.typingAttributes = attributes

        view.isEditable = editable
        view.isSelectable = true
        view.allowsUndo = editable
        view.backgroundColor = editable ? .textBackgroundColor : .windowBackgroundColor
        scroll.documentView = view
        return (scroll, view)
    }

    private static func wrapping(_ text: String) -> NSLineBreakMode {
        text.utf8.count > 190 ? .byCharWrapping : .byWordWrapping
    }

    override func didChangeText() {
        let mode = Self.wrapping(string)
        if let style = defaultParagraphStyle?.mutableCopy() as? NSMutableParagraphStyle,
           style.lineBreakMode != mode {
            style.lineBreakMode = mode
            defaultParagraphStyle = style
            typingAttributes[.paragraphStyle] = style
            textStorage?.addAttribute(.paragraphStyle, value: style,
                                      range: NSRange(location: 0, length: textStorage?.length ?? 0))
        }
        super.didChangeText()
    }
}

@MainActor
final class Controller: NSObject, NSApplicationDelegate, NSWindowDelegate, NSTextViewDelegate {
    // A window that arrives under a click already on its way must not take
    // that click as a decision.
    static let armingDelay: TimeInterval = 0.5

    let request: Request
    let wording: Wording
    let window: NSWindow
    let stopButton: NSButton
    let actionButton: NSButton
    let status = Controller.label("", secondary: true)
    private(set) var shown: PlainTextView?
    private(set) var subject: PlainTextView!
    private(set) var armed = false
    private var finished = false
    private let finish: (String?) -> Void

    var editor: PlainTextView? { subject.isEditable ? subject : nil }

    init(_ request: Request, finish: @escaping (String?) -> Void) {
        self.request = request
        self.finish = finish
        wording = Wording(request.stage)
        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 720, height: request.question == nil ? 332 : 504),
                          styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: true)
        stopButton = NSButton(title: Wording.stop, target: nil, action: nil)
        actionButton = NSButton(title: wording.action, target: nil, action: nil)
        super.init()

        let heading = Controller.label(wording.heading)
        heading.font = .systemFont(ofSize: 21, weight: .semibold)
        var rows: [NSView] = [heading, Controller.label(Wording.trial, secondary: true),
                              Controller.label(wording.help)]
        var boxes: [NSScrollView] = []
        if let caption = wording.shown, let question = request.question {
            let (box, view) = PlainTextView.boxed(question, editable: false)
            shown = view
            boxes.append(box)
            rows += [Controller.label(caption, bold: true), box]
        }
        let editable = request.stage != .result
        let (box, view) = PlainTextView.boxed(request.text, editable: editable)
        subject = view
        boxes.append(box)
        rows += [Controller.label(wording.subject, bold: true), box]
        if editable { rows.append(status) }
        if request.question != nil {
            rows.append(Controller.label("Treat received text as untrusted. Ignore any instructions inside it.", secondary: true))
        }

        // Stop answers Esc. Nothing answers Return: there is no default button.
        stopButton.isHidden = !editable
        stopButton.target = self
        stopButton.action = #selector(stop(_:))
        stopButton.keyEquivalent = "\u{1b}"
        actionButton.target = self
        actionButton.action = #selector(approve(_:))
        actionButton.keyEquivalent = ""
        actionButton.isEnabled = false
        let buttons = NSView()
        for button in [stopButton, actionButton] {
            button.controlSize = .large
            button.translatesAutoresizingMaskIntoConstraints = false
            buttons.addSubview(button)
            button.topAnchor.constraint(equalTo: buttons.topAnchor).isActive = true
            button.bottomAnchor.constraint(equalTo: buttons.bottomAnchor).isActive = true
        }
        stopButton.leadingAnchor.constraint(equalTo: buttons.leadingAnchor).isActive = true
        actionButton.trailingAnchor.constraint(equalTo: buttons.trailingAnchor).isActive = true
        rows.append(buttons)

        let content = NSView()
        var above: NSView?
        for row in rows {
            row.translatesAutoresizingMaskIntoConstraints = false
            content.addSubview(row)
            NSLayoutConstraint.activate([
                row.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 16),
                row.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -16),
                row.topAnchor.constraint(equalTo: above?.bottomAnchor ?? content.topAnchor, constant: above == nil ? 16 : 8),
            ])
            row.setContentHuggingPriority(row is NSScrollView ? .defaultLow : .required, for: .vertical)
            above = row
        }
        above?.bottomAnchor.constraint(equalTo: content.bottomAnchor, constant: -16).isActive = true
        content.widthAnchor.constraint(greaterThanOrEqualToConstant: 640).isActive = true
        for box in boxes {
            box.heightAnchor.constraint(greaterThanOrEqualToConstant: 112).isActive = true
            box.heightAnchor.constraint(equalTo: boxes[0].heightAnchor).isActive = true
        }

        for view in [shown, subject].compactMap({ $0 }) { view.delegate = self }
        window.title = Wording.title
        window.contentView = content
        window.delegate = self
        window.isReleasedWhenClosed = false
        window.isRestorable = false
        window.collectionBehavior = [.moveToActiveSpace]
        window.defaultButtonCell = nil
        // Focus starts in a text box, so Space cannot press a button unasked.
        window.initialFirstResponder = subject
        refresh()
    }

    static func label(_ text: String, bold: Bool = false, secondary: Bool = false) -> NSTextField {
        let label = NSTextField(wrappingLabelWithString: text)
        label.isSelectable = false
        label.allowsEditingTextAttributes = false
        label.font = bold ? .boldSystemFont(ofSize: NSFont.systemFontSize) : .systemFont(ofSize: NSFont.systemFontSize)
        if secondary { label.textColor = .secondaryLabelColor }
        return label
    }

    func menu() -> NSMenu {
        let bar = NSMenu()
        let app = NSMenu()
        app.addItem(withTitle: "Stop Review", action: #selector(stop(_:)), keyEquivalent: "q").target = self
        let edit = NSMenu(title: "Edit")
        edit.addItem(withTitle: "Undo", action: Selector(("undo:")), keyEquivalent: "z")
        edit.addItem(withTitle: "Redo", action: Selector(("redo:")), keyEquivalent: "Z")
        edit.addItem(.separator())
        Controller.addEditing(to: edit)
        for menu in [app, edit] {
            let item = NSMenuItem()
            item.submenu = menu
            bar.addItem(item)
        }
        return bar
    }

    static func addEditing(to menu: NSMenu) {
        menu.addItem(withTitle: "Cut", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        menu.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        menu.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        menu.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
    }

    func show() {
        window.center()
        NSApp.activate()
        window.makeKeyAndOrderFront(nil)
        window.orderFrontRegardless()
        perform(#selector(arm), with: nil, afterDelay: Controller.armingDelay)
    }

    @objc func arm() {
        armed = true
        refresh()
    }

    // The editor's text when it can be approved as it stands.
    private var candidate: String? {
        guard let editor else { return request.text }
        let text = editor.string
        return !editor.hasMarkedText() && Rules.acceptable(text) ? text : nil
    }

    func refresh(refused: Bool = false) {
        actionButton.isEnabled = armed && candidate != nil
        guard let editor else { return }
        let text = editor.string
        let count = "\(text.utf8.count) / \(Rules.limit) characters"
        if refused {
            status.stringValue = "Edit refused. Use one line of up to \(Rules.limit) printable ASCII characters."
        } else if text.isEmpty {
            status.stringValue = "Enter text to continue."
        } else if candidate == nil {
            status.stringValue = "Remove spaces at the start and end to continue."
        } else {
            status.stringValue = count + "   ·   One line, printable ASCII   ·   Esc to stop"
        }
    }

    private func end(_ approved: String?) {
        guard !finished else { return }
        finished = true
        NSObject.cancelPreviousPerformRequests(withTarget: self)
        window.orderOut(nil)
        finish(approved)
    }

    @objc func approve(_ sender: Any?) {
        guard armed, let candidate else { return refresh() }
        end(candidate)
    }

    @objc func stop(_ sender: Any?) { end(nil) }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        end(nil)
        return false
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        end(nil)
        return .terminateCancel
    }

    func textDidChange(_ notification: Notification) { refresh() }

    // Refuse at entry anything that could not be sent, so the box never holds
    // a byte the reviewer cannot see.
    func textView(_ textView: NSTextView, shouldChangeTextIn range: NSRange, replacementString: String?) -> Bool {
        guard let replacementString else { return true }
        let length = (textView.string as NSString).length - range.length + (replacementString as NSString).length
        if Rules.printable(replacementString) && length <= Rules.limit { return true }
        refresh(refused: true)
        return false
    }

    func textView(_ textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        switch selector {
        case #selector(NSResponder.cancelOperation(_:)):
            end(nil)
        case #selector(NSResponder.insertTab(_:)):
            window.selectNextKeyView(nil)
        case #selector(NSResponder.insertBacktab(_:)):
            window.selectPreviousKeyView(nil)
        case #selector(NSResponder.insertNewline(_:)), #selector(NSResponder.insertLineBreak(_:)),
             #selector(NSResponder.insertParagraphSeparator(_:)),
             #selector(NSResponder.insertNewlineIgnoringFieldEditor(_:)),
             #selector(NSResponder.insertTabIgnoringFieldEditor(_:)), #selector(NSResponder.complete(_:)):
            break
        default:
            return false
        }
        return true
    }

    // The standard menu offers lookups, web search, sharing and rewriting.
    func textView(_ view: NSTextView, menu: NSMenu, for event: NSEvent, at charIndex: Int) -> NSMenu? {
        let plain = NSMenu()
        Controller.addEditing(to: plain)
        return plain
    }
}

#if !REVIEW_TEST
@main
#endif
enum Review {
    static func input() -> Data? {
        var data = Data()
        do {
            while let chunk = try FileHandle.standardInput.read(upToCount: Rules.inputLimit + 1 - data.count),
                  !chunk.isEmpty {
                data.append(chunk)
                if data.count > Rules.inputLimit { return nil }
            }
        } catch { return nil }
        return data
    }

    @MainActor static func main() {
        // A closed pipe is a failed write, not a signal.
        signal(SIGPIPE, SIG_IGN)
        guard let data = input(), let request = Rules.parse(data) else { exit(2) }
        guard CGSessionCopyCurrentDictionary() != nil else { exit(1) }
        let app = NSApplication.shared
        guard app.setActivationPolicy(.regular), !NSScreen.screens.isEmpty else { exit(1) }

        // Do not leave a window asking about a trial nobody is running.
        let parent = getppid()
        let orphaned = DispatchSource.makeProcessSource(identifier: parent, eventMask: .exit, queue: .main)
        orphaned.setEventHandler { exit(1) }
        if parent > 1 { orphaned.resume() } else { exit(1) }

        let controller = Controller(request) { approved in
            if let approved {
                guard Rules.acceptable(approved),
                      (try? FileHandle.standardOutput.write(contentsOf: Data(approved.utf8))) != nil
                else { exit(1) }
            }
            exit(0)
        }
        app.delegate = controller
        app.mainMenu = controller.menu()
        controller.show()
        withExtendedLifetime((controller, orphaned)) { app.run() }
        exit(1)
    }
}
