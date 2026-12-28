import type { LanguageModelV3CallOptions, LanguageModelV3StreamPart } from "@ai-sdk/provider"
import assert from "node:assert/strict"
import { test } from "node:test"

import { ollama } from "../src/ollama.ts"

type Prompt = LanguageModelV3CallOptions["prompt"]
const PROMPT: Prompt = [{ role: "user", content: [{ type: "text", text: "Hello" }] }]

/** Asks a stand-in that gives this answer, in these pieces. */
async function ask(answer: string[], prompt = PROMPT, more: Partial<LanguageModelV3CallOptions> = {}) {
  let sent: { address: string; body: Record<string, any> } | undefined
  const fetch = async (address: string, { body }: RequestInit) => {
    sent = { address, body: JSON.parse(String(body)) }
    const parts = answer.map((part) => new TextEncoder().encode(part))
    return new Response(
      new ReadableStream({
        pull: (to) => {
          const part = parts.shift()
          if (part) to.enqueue(part)
          else to.close()
        },
      }),
    )
  }
  const model = ollama("coder", 65536, { baseURL: "https://models.test/v1", fetch })
  const { stream } = await model.doStream({ prompt, ...more })
  const parts: LanguageModelV3StreamPart[] = []
  for await (const part of stream) parts.push(part)
  return { ...sent!, parts }
}
const END = '{"done":true,"done_reason":"stop","prompt_eval_count":7,"eval_count":3}\n'

test("a whole conversation gets to Ollama in its own form", async () => {
  const input = { path: "a.txt" }
  const { address, body } = await ask([END], [
    { role: "system", content: "Be kind" },
    { role: "user", content: [{ type: "text", text: "Look" }, { type: "file", mediaType: "image/png", data: "iVBO" }, { type: "file", mediaType: "image/png", data: new Uint8Array([1, 2, 3]) }] },
    { role: "assistant", content: [{ type: "reasoning", text: "Hm" }, { type: "tool-call", toolCallId: "1", toolName: "read", input }, { type: "tool-call", toolCallId: "2", toolName: "read", input: "broken" }] },
    { role: "tool", content: [
      { type: "tool-result", toolCallId: "1", toolName: "read", output: { type: "text", value: "hi" } },
      { type: "tool-result", toolCallId: "2", toolName: "read", output: { type: "json", value: { a: 1 } } },
    ] },
  ], { maxOutputTokens: 100, tools: [{ type: "function", name: "read", description: "Reads", inputSchema: { type: "object" } }] })
  assert.equal(address, "https://models.test/api/chat")
  assert.deepEqual(body, {
    model: "coder",
    stream: true,
    truncate: false,
    options: { num_ctx: 65536, num_predict: 100 },
    tools: [{ type: "function", function: { name: "read", description: "Reads", parameters: { type: "object" } } }],
    messages: [
      { role: "system", content: "Be kind" },
      { role: "user", content: "Look", images: ["iVBO", "AQID"] },
      { role: "assistant", content: "", thinking: "Hm", tool_calls: [
        { id: "1", function: { name: "read", arguments: input } },
        { id: "2", function: { name: "read", arguments: { input: "broken" } } },
      ] },
      { role: "tool", content: "hi", tool_name: "read", tool_call_id: "1" },
      { role: "tool", content: '{"a":1}', tool_name: "read", tool_call_id: "2" },
    ],
  })
})

test("what Ollama says arrives in order, however it is cut", async () => {
  const lines = [
    '{"message":{"content":"","thinking":"Hm"},"done":false}\n',
    '{"message":{"content":"Grü"},"done":false}\n{"message":{"content":"ße"},"done":false}\n',
    '{"message":{"content":"","tool_calls":[{"function":{"name":"read","arguments":{"path":"a"}}}]},"done":false}\n',
    END,
  ].join("")
  const { parts } = await ask([...lines])
  const seen = parts.map((part) => ("delta" in part ? part.delta : part.type === "tool-call" ? part.input : part.type))
  const text = ["text-start", "Grü", "ße", "text-end"]
  assert.deepEqual(seen, ["stream-start", "reasoning-start", "Hm", "reasoning-end", ...text, '{"path":"a"}', "finish"])
  const end = parts.at(-1)!
  assert.ok(end.type === "finish")
  assert.equal(end.finishReason.unified, "tool-calls")
  assert.deepEqual([end.usage.inputTokens.total, end.usage.outputTokens.total], [7, 3])
  assert.ok(parts.some((part) => part.type === "tool-call" && part.toolCallId))
})

test("an answer that isn't whole is never taken for one", async () => {
  await assert.rejects(ask(['{"message":{"content":"Hi"},"done":false}\n']), /stopped in the middle/)
  await assert.rejects(ask(['{"message":{"content":"Hi"},"done":false}\n\n{"error":"You can\'t"}\n']), /You can't/)
  const { parts } = await ask([END.replace("stop", "length")])
  const end = parts.at(-1)!
  assert.ok(end.type === "finish" && end.finishReason.unified === "length")
  const pdf: Prompt = [{ role: "user", content: [{ type: "file", mediaType: "application/pdf", data: "JVBE" }] }]
  await assert.rejects(ask([END], pdf), /can't read files of the type application\/pdf/)
})
