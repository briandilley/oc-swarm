import type { ServerResponse } from "node:http"
import { setTimeout as sleep } from "node:timers/promises"

/** What the AI does at once: it says something, and then it may use tools. With `stays`, it never comes to an end. */
type Reply = { says?: string; uses?: [tool: string, input: object][]; stays?: true }
/** What follows a prompt, one reply after the other. */
export type Story = { prompt: string; title: string; replies: Reply[] }

type Message = { role: string; content: unknown }
const textOf = ({ content }: Message) =>
  typeof content === "string" ? content : ((content ?? []) as { text?: string }[]).map(({ text }) => text ?? "").join("\n")

/** Stands in for every AI service in the pictures. It knows some prompts and what to do then, and nothing else. */
export class Ai {
  private readonly stories: Story[]
  /** Between two words, in milliseconds. */
  pace = 25
  /** Prompts that it didn't know. */
  readonly unknown: string[] = []

  constructor(stories: Story[]) {
    this.stories = stories
  }

  answer = async (body: string, response: ServerResponse) => {
    const { messages, tools } = JSON.parse(body) as { messages: Message[]; tools?: object[] }
    response.writeHead(200, { "content-type": "text/event-stream" })
    let words = 0
    const send = (delta: object, finish_reason: string | null = null) => {
      const [read, wrote] = [9_000 + messages.length * 700, 1 + Math.round(words * 1.3)]
      const usage = finish_reason ? { prompt_tokens: read, completion_tokens: wrote, total_tokens: read + wrote } : undefined
      const choices = [{ index: 0, delta, finish_reason }]
      response.write(`data: ${JSON.stringify({ id: "x", created: 1, model: "m", object: "chat.completion.chunk", choices, usage })}\n\n`)
    }
    const end = (reason: string) => {
      send({}, reason)
      response.end("data: [DONE]\n\n")
    }
    const told = (message: Message) => this.stories.find(({ prompt }) => textOf(message).includes(prompt))
    const last = messages.findLastIndex((one) => one.role === "user" && told(one))
    const story = last < 0 ? undefined : told(messages[last]!)
    if (!story) this.unknown.push(messages.map(textOf).join("\n").slice(-300))
    // Only a request for a title comes without any.
    if (!tools?.length) {
      send({ content: story?.title ?? "Something else" })
      return end("stop")
    }
    const done = messages.slice(last).filter(({ role }) => role === "assistant").length
    const { says = "", uses = [], stays } = story?.replies[done] ?? { says: "There is nothing more to do." }
    for (const word of says.match(/\s*\S+/g) ?? []) {
      send({ content: word })
      words++
      await sleep(this.pace)
    }
    // Its server ends the connection.
    if (stays) return
    for (const [index, [name, input]] of uses.entries())
      send({ tool_calls: [{ index, id: `call-${done}-${index}`, type: "function", function: { name, arguments: JSON.stringify(input) } }] })
    end(uses.length ? "tool_calls" : "stop")
  }
}
