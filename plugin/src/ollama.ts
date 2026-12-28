// Ollama's own API, which OpenCode doesn't speak. Only there can a request say how large the context
// is, and that nothing may be cut silently. The agent's daemon uses this file too.

import type {
  LanguageModelV3,
  LanguageModelV3CallOptions,
  LanguageModelV3FilePart,
  LanguageModelV3FinishReason,
  LanguageModelV3Message,
  LanguageModelV3StreamPart,
  LanguageModelV3ToolResultOutput,
} from "@ai-sdk/provider"
import { randomUUID } from "node:crypto"

type Part = LanguageModelV3StreamPart
/** What OpenCode gives a model for its requests. */
type Settings = { baseURL: string; fetch: (address: string, init: RequestInit) => Promise<Response> }
type Call = { id?: string; function: { name: string; arguments: unknown } }
type Line = {
  message?: { content?: string; thinking?: string; tool_calls?: Call[] }
  done?: boolean
  done_reason?: string
  prompt_eval_count?: number
  eval_count?: number
  error?: string
}

/** With another context than the published one, the model would load again for everyone. */
export const ollama = (modelId: string, context: number, { baseURL, fetch }: Settings): LanguageModelV3 => ({
  specificationVersion: "v3",
  provider: "ollama",
  modelId,
  supportedUrls: {},
  doGenerate: () => Promise.reject(new Error("This model only streams.")),
  doStream: async (options) => {
    const response = await fetch(new URL("/api/chat", baseURL).href, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(requestOf(modelId, context, options)),
      ...(options.abortSignal && { signal: options.abortSignal }),
    })
    // OpenCode reads the reason from it, as with every other service.
    if (!response.ok) throw response
    return { stream: response.body!.pipeThrough(new TextDecoderStream() as never).pipeThrough(partsOf()) }
  },
})

function requestOf(model: string, context: number, options: LanguageModelV3CallOptions) {
  const tools = options.toolChoice?.type === "none" ? [] : (options.tools ?? [])
  return {
    model,
    messages: options.prompt.flatMap(messagesOf),
    stream: true,
    truncate: false,
    options: {
      num_ctx: context,
      num_predict: options.maxOutputTokens,
      temperature: options.temperature,
      top_p: options.topP,
      top_k: options.topK,
      presence_penalty: options.presencePenalty,
      frequency_penalty: options.frequencyPenalty,
      seed: options.seed,
      stop: options.stopSequences,
    },
    ...(tools.length && {
      tools: tools.flatMap((tool) =>
        tool.type === "function"
          ? [{ type: "function", function: { name: tool.name, description: tool.description, parameters: tool.inputSchema } }]
          : [],
      ),
    }),
  }
}

function messagesOf(message: LanguageModelV3Message): object[] {
  if (message.role === "system") return [{ role: "system", content: message.content }]
  if (message.role === "tool")
    return message.content.flatMap((part) =>
      part.type === "tool-result"
        ? [{ role: "tool", content: resultOf(part.output), tool_name: part.toolName, tool_call_id: part.toolCallId }]
        : [],
    )
  const texts = (kind: "text" | "reasoning") =>
    message.content.flatMap((part) => (part.type === kind ? [part.text] : [])).join("\n")
  const images = message.content.flatMap((part) => (part.type === "file" ? [pictureOf(part)] : []))
  const thinking = texts("reasoning")
  const calls = message.content.flatMap((part) =>
    part.type === "tool-call"
      ? [{ id: part.toolCallId, function: { name: part.toolName, arguments: inputOf(part.input) } }]
      : [],
  )
  return [
    {
      role: message.role,
      content: texts("text"),
      ...(images.length && { images }),
      ...(thinking && { thinking }),
      ...(calls.length && { tool_calls: calls }),
    },
  ]
}

function pictureOf({ data, mediaType }: LanguageModelV3FilePart) {
  if (!mediaType.startsWith("image/")) throw new Error(`This model can't read files of the type ${mediaType}.`)
  if (data instanceof URL) throw new Error("This model can't get pictures from other places.")
  return typeof data === "string" ? data : Buffer.from(data).toString("base64")
}

/** A model may have written something that isn't an object. Ollama only takes those. */
function inputOf(input: unknown) {
  const read = typeof input === "string" ? parsed(input) : input
  return read !== null && typeof read === "object" && !Array.isArray(read) ? read : { input }
}

function parsed(text: string): unknown {
  try {
    return JSON.parse(text)
  } catch {
    return
  }
}

function resultOf(output: LanguageModelV3ToolResultOutput) {
  switch (output.type) {
    case "text":
    case "error-text":
      return output.value
    case "json":
    case "error-json":
      return JSON.stringify(output.value)
    case "execution-denied":
      return output.reason ?? "Not allowed"
    case "content":
      return output.value.map((part) => (part.type === "text" ? part.text : `[${part.type}]`)).join("\n")
  }
}

/** Ollama answers with a line of JSON for every part. */
function partsOf() {
  let text = ""
  let calls = 0
  let ended = false
  let open: { kind: "text" | "reasoning"; id: string } | undefined
  const close = (to: TransformStreamDefaultController<Part>) => {
    if (open) to.enqueue({ type: `${open.kind}-end`, id: open.id })
    open = undefined
  }
  const write = (to: TransformStreamDefaultController<Part>, kind: "text" | "reasoning", delta: string | undefined) => {
    if (!delta) return
    if (open?.kind !== kind) {
      close(to)
      open = { kind, id: randomUUID() }
      to.enqueue({ type: `${kind}-start`, id: open.id })
    }
    to.enqueue({ type: `${kind}-delta`, id: open.id, delta })
  }
  const take = (line: string, to: TransformStreamDefaultController<Part>) => {
    if (!line.trim()) return
    const { message, error, ...end } = JSON.parse(line) as Line
    if (error) throw new Error(error)
    write(to, "reasoning", message?.thinking)
    write(to, "text", message?.content)
    for (const { id, function: { name, arguments: input } } of message?.tool_calls ?? []) {
      close(to)
      calls++
      // Older versions give calls no ID.
      to.enqueue({ type: "tool-call", toolCallId: id || randomUUID(), toolName: name, input: JSON.stringify(input ?? {}) })
    }
    if (!end.done) return
    close(to)
    ended = true
    const unified: LanguageModelV3FinishReason["unified"] =
      calls > 0 ? "tool-calls" : end.done_reason === "length" ? "length" : "stop"
    const [read, written] = [end.prompt_eval_count, end.eval_count]
    to.enqueue({
      type: "finish",
      finishReason: { unified, raw: end.done_reason },
      usage: {
        inputTokens: { total: read, noCache: undefined, cacheRead: undefined, cacheWrite: undefined },
        outputTokens: { total: written, text: undefined, reasoning: undefined },
      },
    })
  }
  return new TransformStream<string, Part>({
    start: (to) => to.enqueue({ type: "stream-start", warnings: [] }),
    transform: (part, to) => {
      const lines = (text + part).split("\n")
      text = lines.pop() ?? ""
      for (const line of lines) take(line, to)
    },
    flush: (to) => {
      take(text, to)
      if (!ended) throw new Error("The server of this model stopped in the middle of its answer.")
    },
  })
}
