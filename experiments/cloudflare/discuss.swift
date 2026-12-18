// One synthetic timer turn per process. Compile with swiftc -parse-as-library.
// The supervisor owns the invitation, consent, deadline and Pair commands.
import Foundation
import FoundationModels

@main
struct Discuss {
    static func fail(_ message: String) -> Never {
        FileHandle.standardError.write(Data((message + "\n").utf8))
        exit(1)
    }

    static func input() throws -> (String, String) {
        // Allow space for JSON escapes while bounding even malformed input.
        let limit = 16 * 1024
        var data = Data()
        while let chunk = try FileHandle.standardInput.read(upToCount: limit + 1 - data.count) {
            if chunk.isEmpty { break }
            data.append(chunk)
            if data.count > limit { fail("Input too large") }
        }
        guard !data.contains(0), String(data: data, encoding: .utf8) != nil,
              let fields = try JSONSerialization.jsonObject(with: data) as? [String: String],
              fields.count == 2, let role = fields["role"], let text = fields["text"],
              text.utf8.count <= 2048 else { fail("Invalid turn") }
        return (role, text)
    }

    static func main() async {
        guard let (role, text) = try? input() else { fail("Invalid turn") }
        // Only the agreed synthetic task crosses the model boundary, in either direction.
        let question = #/how many seconds are in (?:[1-9][0-9]?|two|three|four|five|six|seven|eight|nine|ten) minutes\?/#
        let instructions: String
        switch role {
        case "starter":
            let brief = text.lowercased()
            guard brief.hasPrefix("ask "), brief.hasSuffix("."),
                  (brief.dropFirst(4).dropLast() + "?").wholeMatch(of: question) != nil
            else { fail("Outside the timer exercise") }
            instructions = "Turn the brief into a direct question. Preserve the wording and quantity. Output only the question."
        case "guest":
            guard text.lowercased().wholeMatch(of: question) != nil else { fail("Outside the timer exercise") }
            instructions = "Answer only in digits."
        default:
            fail("Invalid turn")
        }

        let model = SystemLanguageModel.default
        guard case .available = model.availability else { fail("On-device model unavailable") }
        let session = LanguageModelSession(model: model, tools: [], instructions: instructions)
        let options = GenerationOptions(samplingMode: .greedy, maximumResponseTokens: 64)
        guard let response = try? await session.respond(to: text, options: options) else {
            fail("On-device generation failed")
        }
        let output = response.content.trimmingCharacters(in: .whitespacesAndNewlines)
        guard output.utf8.count <= 512,
              role == "starter" ? output.lowercased().wholeMatch(of: question) != nil
                                : output.wholeMatch(of: #/[0-9]{1,4}/#) != nil
        else { fail("Unexpected model output") }
        FileHandle.standardOutput.write(Data(output.utf8))
    }
}
