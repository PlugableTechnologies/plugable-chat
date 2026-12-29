import Foundation
import MLX
import MLXLLM
import MLXLMCommon

import Tokenizers

struct Message: Decodable {
    let role: String
    let content: String
}
struct Request: Decodable {
    let messages: [Message]
    let tools: [[String: JSONValue]]?

    // Qwen XML parameters arrive as text. Convert only numeric fields declared
    // by a single exposed schema. Preserve identifier strings such as ZIP codes.
    func normalized(_ call: ToolCall.Function) throws -> ToolCall.Function {
        let matches = (tools ?? []).compactMap { entry -> [String: JSONValue]? in
            guard case .object(let f) = entry["function"],
                  case .string(let name) = f["name"],
                  name == call.name || name.hasSuffix("___" + call.name) else { return nil }
            return f
        }
        guard matches.count == 1, let f = matches.first, case .string(let name) = f["name"]
        else { throw CocoaError(.coderInvalidValue) }
        var args = call.arguments
        if case .object(let schema) = f["parameters"],
           case .object(let fields) = schema["properties"] {
            for (key, field) in fields {
                guard case .object(let spec) = field, case .string(let type) = spec["type"],
                      case .string(let raw) = args[key] else { continue }
                if type == "integer" || type == "number" {
                    if let n = Int(raw) { args[key] = .int(n) }
                    else if type == "number", let n = Double(raw), n.isFinite { args[key] = .double(n) }
                    else { throw CocoaError(.coderInvalidValue) }
                }
            }
        }
        return ToolCall.Function(name: name, arguments: args)
    }
}

extension JSONValue {
    var schemaValue: any Sendable {
        switch self {
        // The chat template throws on NSNull, so one tool with "default": null failed every question asked with it.
        case .null: return (any Sendable)?.none
        case .bool(let v): return v
        case .int(let v): return v
        case .double(let v): return v
        case .string(let v): return v
        case .array(let v): return v.map { $0.schemaValue }
        case .object(let v): return v.mapValues { $0.schemaValue }
        }
    }
}

// Keep the wire protocol private to the parent process. No HTTP listener or prompt logs.
func send(_ values: [String: String]) throws {
    var data = try JSONEncoder().encode(values)
    data.append(10)
    try FileHandle.standardOutput.write(contentsOf: data)
}

guard CommandLine.arguments.count == 2 else { exit(64) }
let directory = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
// The default cache scales with system RAM, which is shared with other GPU clients.
// Limit unused buffers independently of the weights and the live attention cache.
Memory.cacheLimit = 64 * 1024 * 1024
let pressure = DispatchSource.makeMemoryPressureSource(eventMask: [.warning, .critical], queue: .global())
pressure.setEventHandler { Memory.clearCache() }
pressure.resume()
let container: ModelContainer
do {
    container = try await LLMModelFactory.shared.loadContainer(
        from: directory, using: LocalLoader())
    Memory.clearCache()
    try send(["ready": "mlx-qwen3.5-4b"])
} catch {
    try send(["error":"Unable to open the local Qwen model. Check the MLX files."])
    exit(1)
}
requests: while let line = readLine() {
    do {
        let request = try JSONDecoder().decode(Request.self, from: Data(line.utf8))
        // Keep short follow-ups and structured calls on the direct decoding path.
        let brief = request.messages.last?.content.range(
            of: #"\b(only|just|one word|digits|no explanation|no spaces)\b"#,
            options: [.regularExpression, .caseInsensitive]) != nil
        let direct = brief || request.tools?.isEmpty == false ||
            request.messages.contains { $0.role == "assistant" || $0.role == "tool" }
        var messages = request.messages.map { ["role": $0.role, "content": $0.content] }
        if brief && request.tools?.isEmpty != false &&
            messages.first?["role"] == "system" && !request.messages.contains(where: { $0.role == "tool" }) {
            messages[0]["content", default: ""] += " When the user supplies a mapping, apply it. Example: if the input is red and the rule is return stop for red and go for green, answer stop. Preserve entire fields in extraction tasks."
        }
        try send(["phase": "prepare"])
        // Without a limit, about 3 in 10 short vague questions were thought about until the tokens ran out, and the
        // person saw an error in place of an answer. Closing the thinking early was not enough: the model went on
        // thinking in its answer. Nothing has been shown while it thinks, so at the limit ask again without thinking.
        let thinkingLimit = 2048
        var complete = false
        attempts: for direct in direct ? [true] : [false, true] {
            let input = try await container.prepare(input: UserInput(
                messages: messages,
                tools: request.tools?.map { $0.mapValues { $0.schemaValue } },
                additionalContext: ["enable_thinking": !direct]))
            guard input.text.tokens.size <= 16384 else {
                try send(["error":"Context too long. Start a new chat or select fewer sources."])
                continue requests
            }
            let parameters = GenerateParameters(
                maxTokens: 4096,
                temperature: direct ? 0 : 0.6,
                topP: direct ? 1 : 0.95,
                topK: direct ? 0 : 20,
                // Smaller forwards reduce peak temporary allocations on a busy Metal device.
                prefill: .init(stepSize: 256))
            try send(["phase": "prefill"])
            let stream = try await container.generate(input: input, parameters: parameters)
            try send(["phase": "decode"])
            var thinking = 0, shown = false
            for await event in stream {
                switch event {
                case .chunk(let text):
                    shown = true
                    try send(["token": text])
                case .reasoning:
                    thinking += 1
                    if thinking >= thinkingLimit && !shown { continue attempts }
                case .info(let info):
                    complete = info.stopReason != .length
                case .toolCall(let call):
                    shown = true
                    let json = try JSONEncoder().encode(request.normalized(call.function))
                    try send(["token":"<tool_call>" + String(decoding: json, as: UTF8.self) + "</tool_call>"])
                case .rejectedToolCall: throw CocoaError(.coderInvalidValue)
                default: break
                }
            }
            break
        }
        try send(complete ? ["done":"true"] : ["error":"Generation stopped before completion. Try a shorter question."])
    } catch {
        try send(["error":"MLX could not generate a response. Check your selected tools and retry."])
    }
}
