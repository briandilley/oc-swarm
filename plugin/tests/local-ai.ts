import { createServer, type Server } from "node:http"
import type { AddressInfo } from "node:net"

type Message = { role: string; content: unknown }
const textOf = ({ content }: Message) =>
  typeof content === "string" ? content : ((content ?? []) as { text?: string }[]).map(({ text }) => text ?? "").join("\n")

/** Stands in for the AI of a local session. A prompt such as `remote_list {}` has it use that
 * tool, once for each line. Then it says that it is done. */
export class LocalAi {
  private readonly server: Server
  /** The tools that it was offered last. */
  tools: string[] = []
  /** Everything that it was sent. */
  seen = ""
  /** Each request: the session of OpenCode that it was for, how that began, and what came last. */
  asked: { session: string; first: string; last: string }[] = []
  /** What the last tool returned. */
  returned = ""

  constructor() {
    this.server = createServer(async (request, response) => {
      let body = ""
      for await (const part of request) body += part
      this.seen += body
      const { messages, tools } = JSON.parse(body) as { messages: Message[]; tools?: { function: { name: string } }[] }
      const [first, last] = [messages.find(({ role }) => role === "user"), messages.at(-1)].map((one) => (one ? textOf(one).slice(0, 300) : ""))
      this.asked.push({ session: `${request.headers["x-session-id"]}`, first: first!, last: last! })
      const send = (delta: object, finish_reason: string | null = null) =>
        response.write(
          `data: ${JSON.stringify({ id: "x", created: 1, model: "test", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason }] })}\n\n`,
        )
      response.writeHead(200, { "content-type": "text/event-stream" })
      if (tools) {
        this.tools = tools.map((tool) => tool.function.name)
        const last = messages.findLastIndex((one) => one.role === "user" && /^\w+ \{/m.test(textOf(one)))
        const lines = last < 0 ? [] : textOf(messages[last]!).split("\n").filter((line) => /^\w+ \{/.test(line))
        const results = messages.slice(last).filter(({ role }) => role === "tool")
        if (results.length) this.returned = textOf(results.at(-1)!)
        // After a restart, it does again what it doesn't know the end of.
        const again = /server restarted/i.test(textOf(messages.at(-1)!))
        const line = lines[again ? Math.max(results.length - 1, 0) : results.length]
        if (line) {
          const [name, input] = [line.slice(0, line.indexOf(" ")), line.slice(line.indexOf(" ") + 1)]
          send({ tool_calls: [{ index: 0, id: `call-${Date.now()}`, type: "function", function: { name, arguments: input } }] })
          send({}, "tool_calls")
          return void response.end("data: [DONE]\n\n")
        }
      }
      send({ content: "Done here" })
      send({}, "stop")
      response.end("data: [DONE]\n\n")
    })
  }

  /** Starts it, and returns the settings with which OpenCode uses it. */
  async start() {
    await new Promise<void>((ready) => this.server.listen(0, "127.0.0.1", ready))
    const { port } = this.server.address() as AddressInfo
    const settings = { baseURL: `http://127.0.0.1:${port}/v1`, apiKey: "none" }
    const models = { test: { name: "Test" } }
    return { providers: { nobody: { name: "Nobody", package: "@opencode/ai/providers/openai-compatible", settings, models } } }
  }

  stop() {
    this.server.closeAllConnections()
    this.server.close()
  }
}
