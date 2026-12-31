import type { ServerResponse } from "node:http"

const FILE = JSON.stringify({ path: "a.txt" })
const events = (...all: { type?: string; [more: string]: unknown }[]) =>
  all.map((one) => `${one.type ? `event: ${one.type}\n` : ""}data: ${JSON.stringify(one)}\n\n`)
const lines = (...all: object[]) => all.map((one) => `${JSON.stringify(one)}\n`)
const chunk = (delta: object, finish_reason: string | null = null) => ({ id: "x", created: 1, model: "m", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason }] })
const message = { type: "message_start", message: { id: "m", role: "assistant", content: [], usage: { input_tokens: 5, output_tokens: 1 } } }
const block = (stop_reason: string, content_block: object, ...deltas: object[]) =>
  events(
    message,
    { type: "content_block_start", index: 0, content_block },
    ...deltas.map((delta) => ({ type: "content_block_delta", index: 0, delta })),
    { type: "content_block_stop", index: 0 },
    { type: "message_delta", delta: { stop_reason }, usage: { output_tokens: 5 } },
    { type: "message_stop" },
  )
const completed = { type: "response.completed", response: { id: "r", output: [], usage: { input_tokens: 5, output_tokens: 5, total_tokens: 10 } } }
const call = { type: "function_call", id: "fc", call_id: "c", name: "read" }
const text = { type: "message", id: "m", role: "assistant" }

/** What each path answers, in the parts in which it comes: reading `a.txt`, and `All done`. */
const ANSWERS: Record<string, { tool: string[]; done: string[] }> = {
  "/v1/chat/completions": {
    tool: [
      ...events(
        chunk({ tool_calls: [{ index: 0, id: "c", type: "function", function: { name: "read", arguments: "" } }] }),
        chunk({ tool_calls: [{ index: 0, function: { arguments: FILE.slice(0, 5) } }] }),
        chunk({ tool_calls: [{ index: 0, function: { arguments: FILE.slice(5) } }] }),
        chunk({}, "tool_calls"),
      ),
      "data: [DONE]\n\n",
    ],
    done: [...events(chunk({ content: "All " }), chunk({ content: "done" }), chunk({}, "stop")), "data: [DONE]\n\n"],
  },
  "/v1/messages": {
    tool: block(
      "tool_use",
      { type: "tool_use", id: "c", name: "read", input: {} },
      { type: "input_json_delta", partial_json: FILE.slice(0, 5) },
      { type: "input_json_delta", partial_json: FILE.slice(5) },
    ),
    done: block("end_turn", { type: "text", text: "" }, { type: "text_delta", text: "All " }, { type: "text_delta", text: "done" }),
  },
  "/v1/responses": {
    tool: events(
      { type: "response.output_item.added", output_index: 0, item: { ...call, arguments: "" } },
      { type: "response.function_call_arguments.delta", item_id: "fc", output_index: 0, delta: FILE.slice(0, 5) },
      { type: "response.function_call_arguments.delta", item_id: "fc", output_index: 0, delta: FILE.slice(5) },
      { type: "response.output_item.done", output_index: 0, item: { ...call, arguments: FILE, status: "completed" } },
      completed,
    ),
    done: events(
      { type: "response.output_item.added", output_index: 0, item: { ...text, content: [] } },
      { type: "response.output_text.delta", item_id: "m", output_index: 0, content_index: 0, delta: "All " },
      { type: "response.output_text.delta", item_id: "m", output_index: 0, content_index: 0, delta: "done" },
      { type: "response.output_item.done", output_index: 0, item: { ...text, content: [{ type: "output_text", text: "All done" }] } },
      completed,
    ),
  },
  "/api/chat": {
    tool: lines(
      { message: { role: "assistant", content: "", thinking: "Hm" }, done: false },
      { message: { role: "assistant", content: "", tool_calls: [{ id: "c", function: { name: "read", arguments: { path: "a.txt" } } }] }, done: false },
      { message: { role: "assistant", content: "" }, done: true, done_reason: "stop", prompt_eval_count: 5, eval_count: 5 },
    ),
    done: lines(
      { message: { role: "assistant", content: "All " }, done: false },
      { message: { role: "assistant", content: "done" }, done: false },
      { message: { role: "assistant", content: "" }, done: true, done_reason: "stop", prompt_eval_count: 5, eval_count: 5 },
    ),
  },
}
export const PATHS = Object.keys(ANSWERS)

/** A request that the model got, without those for titles. */
type Asked = { path: string; body: string; model: string; running: boolean; finish: () => void }

/** Stands in for someone's models. A prompt with "use a tool" has them read `a.txt`, and one with "take long" stops
 * in the middle of its answer until the test goes on. */
export class Models {
  asked: Asked[] = []
  /** Whether the server doesn't answer anyone. */
  down = false

  ask = (path: string, body: string, response: ServerResponse) => {
    if (this.down) return void response.destroy()
    const answer = ANSWERS[path]
    if (!answer) return void response.writeHead(404).end("{}")
    const kind = path === "/api/chat" ? "application/x-ndjson" : "text/event-stream"
    response.writeHead(200, { "content-type": kind })
    const { model, tools } = JSON.parse(body) as { model: string; tools?: object[] }
    // Only titles come without any. They say something else, or a test that waits for the answer could see the title and go on
    // too early.
    if (!tools?.length) return void response.end(answer.done.join("").replaceAll("All ", "A title when "))
    const wish = body.match(/use a tool|take long|only answer/g)?.at(-1)
    // Up to the first word, so that OpenCode shows something of it already.
    const half = answer.done.findIndex((part) => part.includes("All ")) + 1
    const one = { path, body, model, running: true, finish: () => void response.end(answer.done.slice(half).join("")) }
    this.asked.push(one)
    response.on("close", () => (one.running = false))
    if (wish === "take long") return void response.write(answer.done.slice(0, half).join(""))
    response.end((wish === "use a tool" && !body.includes("INSIDE") ? answer.tool : answer.done).join(""))
  }
}
