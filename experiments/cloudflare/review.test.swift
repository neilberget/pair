// Checks for review.swift that never put a window on screen. Build both files
// with -D REVIEW_TEST and run the result. Pass the path of a normal build of
// review.swift to also try requests it must refuse before any window exists.
//
// Windows here are built and inspected but never ordered in. The handlers are
// called on those unseen windows with a stand-in for standard output, so no
// review is shown and nothing is approved for a supervisor.
import AppKit

@main
enum ReviewTest {
    static var failures = 0

    static func check(_ ok: Bool, _ name: String) {
        if ok { return }
        failures += 1
        print("FAIL · " + name)
    }

    static func json(_ fields: [String: Any]) -> Data {
        try! JSONSerialization.data(withJSONObject: fields)
    }

    static let every = String(decoding: Array(UInt8(0x21)...UInt8(0x7E)), as: UTF8.self)
    static let longest = String(repeating: "W", count: 360)

    static let valid: [(String, Data, Request)] = [
        ("brief", json(["stage": "brief", "text": "Ask how many seconds are in four minutes."]),
         Request(stage: .brief, text: "Ask how many seconds are in four minutes.", question: nil)),
        ("question", json(["stage": "question", "text": "How many seconds are in four minutes?"]),
         Request(stage: .question, text: "How many seconds are in four minutes?", question: nil)),
        ("reply", json(["stage": "reply", "text": "240", "question": "How many seconds are in four minutes?"]),
         Request(stage: .reply, text: "240", question: "How many seconds are in four minutes?")),
        ("result", json(["stage": "result", "text": "240", "question": "How many seconds are in four minutes?"]),
         Request(stage: .result, text: "240", question: "How many seconds are in four minutes?")),
        ("every printable byte", json(["stage": "question", "text": every]),
         Request(stage: .question, text: every, question: nil)),
        ("360 bytes twice", json(["stage": "reply", "text": longest, "question": longest]),
         Request(stage: .reply, text: longest, question: longest)),
        ("escaped ASCII", Data(#"{"stage":"brief","text":"\u0041 b"}"#.utf8),
         Request(stage: .brief, text: "A b", question: nil)),
        ("surrounding JSON space", Data(" {\"stage\" : \"brief\",\n\t\"text\":\"a\"}\r\n".utf8),
         Request(stage: .brief, text: "a", question: nil)),
    ]

    static let invalid: [(String, Data)] = [
        ("empty input", Data()),
        ("not JSON", Data("hello".utf8)),
        ("array", Data("[]".utf8)),
        ("bare string", Data(#""brief""#.utf8)),
        ("empty object", Data("{}".utf8)),
        ("trailing bytes", Data(#"{"stage":"brief","text":"a"}x"#.utf8)),
        ("no text", json(["stage": "brief"])),
        ("no stage", json(["text": "a"])),
        ("unknown stage", json(["stage": "approve", "text": "a"])),
        ("stage in capitals", json(["stage": "Brief", "text": "a"])),
        ("extra field", json(["stage": "brief", "text": "a", "note": "b"])),
        ("question on brief", json(["stage": "brief", "text": "a", "question": "b"])),
        ("question on question", json(["stage": "question", "text": "a", "question": "b"])),
        ("reply without question", json(["stage": "reply", "text": "a"])),
        ("result without question", json(["stage": "result", "text": "a"])),
        ("extra field on reply", json(["stage": "reply", "text": "a", "question": "b", "note": "c"])),
        ("empty text", json(["stage": "brief", "text": ""])),
        ("leading space", json(["stage": "brief", "text": " a"])),
        ("trailing space", json(["stage": "brief", "text": "a "])),
        ("only a space", json(["stage": "brief", "text": " "])),
        ("361 bytes", json(["stage": "brief", "text": longest + "W"])),
        ("line feed", json(["stage": "brief", "text": "a\nb"])),
        ("carriage return", json(["stage": "brief", "text": "a\rb"])),
        ("tab", json(["stage": "brief", "text": "a\tb"])),
        ("escape character", Data(#"{"stage":"brief","text":"a\u001bb"}"#.utf8)),
        ("delete character", Data(#"{"stage":"brief","text":"a\u007fb"}"#.utf8)),
        ("NUL", Data(#"{"stage":"brief","text":"a\u0000b"}"#.utf8)),
        ("escaped non-ASCII", Data(#"{"stage":"brief","text":"caf\u00e9"}"#.utf8)),
        ("raw non-ASCII", Data(#"{"stage":"brief","text":"café"}"#.utf8)),
        ("line separator", Data(#"{"stage":"brief","text":"a\u2028b"}"#.utf8)),
        ("number", json(["stage": "brief", "text": 240])),
        ("null", json(["stage": "brief", "text": NSNull()])),
        ("nested", json(["stage": "brief", "text": ["a"]])),
        ("empty question", json(["stage": "reply", "text": "a", "question": ""])),
        ("two-line question", json(["stage": "result", "text": "a", "question": "b\nc"])),
        ("long question", json(["stage": "result", "text": "a", "question": longest + "W"])),
        ("byte order mark", Data([0xEF, 0xBB, 0xBF]) + Data(#"{"stage":"brief","text":"a"}"#.utf8)),
        ("UTF-16", #"{"stage":"brief","text":"a"}"#.data(using: .utf16)!),
        ("oversize", Data(#"{"stage":"brief","text":"a"}"#.utf8) + Data(repeating: 0x20, count: Rules.inputLimit)),
    ]

    static func rules() {
        for text in ["a", "240", every, longest, "a  b", "<a href=\"https://example.invalid\">x</a>"] {
            check(Rules.acceptable(text), "accepts " + text.prefix(12))
        }
        for text in ["", " ", " a", "a ", longest + "W", "a\nb", "a\tb", "a\u{7f}", "é", "a\u{0}b", "a\r\nb"] {
            check(!Rules.acceptable(text), "refuses text \(Array(text.utf8.prefix(6)))")
        }
        for (name, data, expected) in valid { check(Rules.parse(data) == expected, "parses " + name) }
        for (name, data) in invalid { check(Rules.parse(data) == nil, "refuses " + name) }
    }

    @MainActor static func labels(_ controller: Controller) -> [String] {
        var found = [controller.window.title]
        var pending = controller.window.contentView.map { [$0] } ?? []
        while let view = pending.popLast() {
            if view is NSTextView { continue }
            if let field = view as? NSTextField { found.append(field.stringValue) }
            if let button = view as? NSButton { found.append(button.title) }
            pending += view.subviews
        }
        return found
    }

    @MainActor static func plain(_ view: PlainTextView, _ name: String) {
        check(!view.isRichText && !view.importsGraphics && !view.isAutomaticLinkDetectionEnabled
            && !view.isAutomaticDataDetectionEnabled && !view.isAutomaticTextReplacementEnabled
            && !view.isAutomaticQuoteSubstitutionEnabled && !view.isAutomaticDashSubstitutionEnabled
            && !view.isAutomaticSpellingCorrectionEnabled && !view.smartInsertDeleteEnabled
            && view.writingToolsBehavior == .none && view.registeredDraggedTypes.isEmpty
            && view.readablePasteboardTypes == [.string], name + " is plain text only")
        let storage = view.textStorage!
        var plainRuns = true
        storage.enumerateAttributes(in: NSRange(location: 0, length: storage.length)) { attributes, _, _ in
            let font = attributes[.font] as? NSFont
            if attributes[.link] != nil || attributes[.attachment] != nil || font?.isFixedPitch != true {
                plainRuns = false
            }
        }
        check(plainRuns, name + " has one fixed-width run and no link")
    }

    // Every byte gets its own cell inside the box, including spaces at a wrap.
    @MainActor static func grid(_ view: PlainTextView, _ name: String) {
        let manager = view.layoutManager!
        let container = view.textContainer!
        manager.ensureLayout(for: container)
        let count = (view.string as NSString).length
        var cells = Set<String>()
        var rows = Set<CGFloat>()
        var inside = true
        for index in 0..<count {
            let glyphs = manager.glyphRange(forCharacterRange: NSRange(location: index, length: 1), actualCharacterRange: nil)
            let cell = manager.boundingRect(forGlyphRange: glyphs, in: container)
            if glyphs.length != 1 || cell.width < 1 || cell.minX < 0 || cell.maxX > container.size.width + 0.5 {
                inside = false
            }
            cells.insert("\(cell.minX),\(cell.minY)")
            rows.insert(cell.minY)
        }
        check(inside, name + " keeps every byte inside the box")
        check(cells.count == count, name + " gives every byte its own cell")
        check(count < 200 || rows.count > 1, name + " wraps long lines")
        let height = manager.usedRect(for: container).height + 2 * view.textContainerInset.height
        check(height <= view.visibleRect.height, name + " shows all lines without scrolling")
    }

    @MainActor static func windows() {
        let hostile = "<b>ZQXJ</b> https://example.invalid/%41 &amp; file:///etc/hosts \\n \u{60}rm\u{60}"
        let spaced = "x" + String(repeating: " ", count: 358) + "x"
        let cases: [(Request, String, Bool, String)] = [
            (Request(stage: .brief, text: hostile, question: nil), "Draft question", true, "starter"),
            (Request(stage: .question, text: longest, question: nil), "Send question", true, "starter"),
            (Request(stage: .reply, text: spaced, question: hostile), "Send reply", true, "guest"),
            (Request(stage: .result, text: hostile, question: spaced), "Done", false, "starter"),
        ]
        for (request, action, editable, side) in cases {
            let name = request.stage.rawValue
            var results: [String?] = []
            let controller = Controller(request) { results.append($0) }
            controller.window.layoutIfNeeded()

            check(controller.subject.string == request.text, name + " shows the text byte for byte")
            check(controller.shown?.string == request.question, name + " shows the question byte for byte")
            check(controller.subject.isEditable == editable, name + " edits only a draft")
            check(controller.shown?.isEditable != true, name + " cannot edit received text")
            plain(controller.subject, name)
            grid(controller.subject, name)
            if let shown = controller.shown {
                plain(shown, name + " question")
                grid(shown, name + " question")
            }

            let words = labels(controller)
            check(!words.contains { $0.contains("ZQXJ") || $0.contains("WWWW") }, name + " keeps request text out of labels")
            check(words.contains(Wording.trial) && words.contains { $0.hasPrefix(side.capitalized + " · ") }, name + " names the trial and the side")
            check((request.question == nil) || words.contains { $0.contains("Untrusted text") }, name + " marks received text")
            check(controller.actionButton.title == action && controller.stopButton.title == "Stop", name + " has the expected buttons")
            check(controller.stopButton.isHidden == !editable, name + " only offers Stop before completion")
            check(controller.stopButton.keyEquivalent == "\u{1b}" && controller.actionButton.keyEquivalent.isEmpty
                && controller.window.defaultButtonCell == nil, name + " answers Esc with Stop and Return with nothing")
            check(controller.window.initialFirstResponder === controller.subject, name + " starts in a text box")

            // Not yet armed: the window has only just appeared.
            check(!controller.actionButton.isEnabled, name + " starts with its action off")
            controller.approve(nil)
            check(results.isEmpty, name + " ignores an early press")
            controller.arm()
            check(controller.actionButton.isEnabled, name + " arms its action")
            check(!controller.window.isVisible, name + " stayed off screen")

            if let editor = controller.editor {
                let delegate: NSTextViewDelegate = controller
                let end = NSRange(location: (editor.string as NSString).length, length: 0)
                for refused in ["\n", "\r\n", "\t", "é", "\u{2028}", "a\nb", "\u{1b}", String(repeating: "W", count: 361)] {
                    check(delegate.textView?(editor, shouldChangeTextIn: end, replacementString: refused) == false,
                          name + " refuses to enter \(Array(refused.utf8.prefix(4)))")
                }
                check(controller.status.stringValue.contains("Edit refused"), name + " says an entry was refused")
                check(delegate.textView?(editor, doCommandBy: #selector(NSResponder.insertNewline(_:))) == true
                    && editor.string == request.text && results.isEmpty, name + " does nothing on Return")

                let all = NSRange(location: 0, length: (editor.string as NSString).length)
                editor.insertText("", replacementRange: all)
                check(editor.string.isEmpty && !controller.actionButton.isEnabled, name + " holds an empty draft")
                editor.insertText("240 ", replacementRange: NSRange(location: 0, length: 0))
                check(editor.string == "240 " && !controller.actionButton.isEnabled, name + " holds a draft ending in a space")
                controller.approve(nil)
                check(results.isEmpty, name + " cannot approve a held draft")
                editor.insertText("", replacementRange: NSRange(location: 3, length: 1))
                check(editor.string == "240" && controller.actionButton.isEnabled, name + " releases a corrected draft")
                editor.insertText(String(repeating: "W", count: 358), replacementRange: NSRange(location: 3, length: 0))
                check(editor.string == "240", name + " stops at 360 bytes")
                editor.insertText("\"x\\y\"", replacementRange: NSRange(location: 0, length: 3))
                let wideWords = Array(repeating: String(repeating: "W", count: 44), count: 8).joined(separator: " ")
                editor.insertText(wideWords, replacementRange: NSRange(location: 0, length: 5))
                grid(editor, name + " after a long paste")
                editor.insertText("\"x\\y\"", replacementRange: NSRange(location: 0, length: wideWords.count))
                controller.approve(nil)
                check(results == ["\"x\\y\""], name + " returns the edited text exactly")
            } else {
                controller.approve(nil)
                check(results == [request.text], name + " returns the text unchanged")
            }
            controller.stop(nil)
            controller.approve(nil)
            check(results.count == 1, name + " decides once")
        }

        // Each way out other than the action returns nothing.
        let request = Request(stage: .reply, text: "240", question: "How many seconds are in four minutes?")
        let exits: [(String, (Controller) -> Void)] = [
            ("Stop", { $0.stop(nil) }),
            ("Esc in the draft", { _ = ($0 as NSTextViewDelegate).textView?($0.subject, doCommandBy: #selector(NSResponder.cancelOperation(_:))) }),
            ("Esc in the question", { _ = ($0 as NSTextViewDelegate).textView?($0.shown!, doCommandBy: #selector(NSResponder.cancelOperation(_:))) }),
            ("closing the window", { _ = $0.windowShouldClose($0.window) }),
            ("quitting", { _ = $0.applicationShouldTerminate(NSApplication.shared) }),
        ]
        for (name, leave) in exits {
            var results: [String?] = []
            let controller = Controller(request) { results.append($0) }
            controller.arm()
            leave(controller)
            check(results.count == 1 && results[0] == nil, name + " returns nothing")
        }
        check(NSApplication.shared.windows.allSatisfy { !$0.isVisible }, "no window was shown")
    }

    // The real program, only with requests it refuses before it starts AppKit.
    static func refusals(_ path: String) {
        for (name, data) in invalid {
            let process = Process()
            let (input, output, errors) = (Pipe(), Pipe(), Pipe())
            process.executableURL = URL(fileURLWithPath: path)
            process.standardInput = input
            process.standardOutput = output
            process.standardError = errors
            guard (try? process.run()) != nil else { return check(false, "starts the program") }
            let late = DispatchWorkItem { process.terminate() }
            DispatchQueue.global().asyncAfter(deadline: .now() + 10, execute: late)
            try? input.fileHandleForWriting.write(contentsOf: data)
            try? input.fileHandleForWriting.close()
            let printed = output.fileHandleForReading.readDataToEndOfFile()
            let complained = errors.fileHandleForReading.readDataToEndOfFile()
            process.waitUntilExit()
            late.cancel()
            check(process.terminationReason == .exit && process.terminationStatus == 2
                && printed.isEmpty && complained.isEmpty, "program refuses " + name + " silently with status 2")
        }
    }

    @MainActor static func main() {
        signal(SIGPIPE, SIG_IGN)
        rules()
        guard failures == 0 else { exit(1) }
        _ = NSApplication.shared
        windows()
        let arguments = CommandLine.arguments.dropFirst()
        if failures == 0, let path = arguments.first { refusals(path) }
        guard failures == 0 else { exit(1) }
        print("PASS · rules, four unseen windows" + (arguments.isEmpty ? "" : " and \(invalid.count) refused requests"))
    }
}
