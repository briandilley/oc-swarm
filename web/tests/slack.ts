import { createHash } from "node:crypto"
import { createServer, type Server } from "node:http"
import type { AddressInfo, Socket } from "node:net"
import { setTimeout as sleep } from "node:timers/promises"

export const APP_TOKEN = "xapp-1-planted-app-token"
export const BOT_TOKEN = "xoxb-planted-bot-token"

const PEOPLE = [
  { id: "UBOT", name: "fern", is_bot: true },
  { id: "U1", name: "alex" },
  { id: "U2", name: "riley" },
  { id: "U3", name: "robin", is_restricted: true },
]

/** One whole text for a web socket. */
function frame(what: object) {
  const text = Buffer.from(JSON.stringify(what))
  const size = text.length < 126 ? [text.length] : [126, text.length >> 8, text.length & 255]
  return Buffer.concat([Buffer.from([0x81, ...size]), text])
}

/** As much of Slack as the pages need. `crates/server/tests/support/slack.rs` has the rest. */
export class Slack {
  private server?: Server
  private readonly sockets = new Set<Socket>()
  address = ""
  channels = [
    { id: "C1", name: "greenhouse" },
    { id: "C2", name: "notes", is_archived: true },
  ]
  /** What people and the bot wrote, by its time. */
  private readonly messages = new Map<string, { channel: string; thread_ts?: string; user: string; text: string; ts: string }>()
  private last = 0

  static async start() {
    const slack = new Slack()
    const server = createServer((request, response) => {
      const url = new URL(request.url!, slack.address)
      let body = ""
      request.on("data", (piece) => (body += piece))
      request.on("end", () => {
        const answer = slack.answer(url.pathname.replace("/api/", ""), url.searchParams, body, request.headers.authorization)
        response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(answer))
      })
    })
    server.on("upgrade", (request, socket: Socket) => {
      slack.sockets.add(socket)
      socket.on("error", () => {}).on("close", () => slack.sockets.delete(socket))
      const key = `${request.headers["sec-websocket-key"]}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`
      const accept = createHash("sha1").update(key).digest("base64")
      socket.write(`HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-accept: ${accept}\r\n\r\n`)
      socket.write(frame({ type: "hello" }))
    })
    await new Promise<void>((listening) => server.listen(0, "127.0.0.1", listening))
    slack.server = server
    slack.address = `http://127.0.0.1:${(server.address() as AddressInfo).port}/api/`
    return slack
  }

  async stop() {
    for (const socket of this.sockets) socket.destroy()
    this.server?.closeAllConnections()
    await new Promise((closed) => this.server?.close(closed))
  }

  /** Waits until a bot is there. */
  async connected() {
    for (const end = Date.now() + 30_000; !this.sockets.size; await sleep(50))
      if (Date.now() > end) throw new Error("no bot connected")
  }

  /** Each message has a time of its own. */
  private now() {
    this.last = Math.max(this.last + 1, Date.now() * 1000)
    return (this.last / 1_000_000).toFixed(6)
  }

  /** Someone writes to the bot in a direct message, or in a channel. Returns the time of the message, which is also its thread. */
  write(user: string, text: string, { channel = "D1", thread }: { channel?: string; thread?: string } = {}) {
    const ts = this.now()
    const message = { user, text, ts, channel, ...(thread && { thread_ts: thread }) }
    this.messages.set(ts, message)
    const event = { type: "message", ...message, channel_type: channel.startsWith("D") ? "im" : "channel" }
    const payload = { team_id: "T1", event_id: `E${ts}`, event }
    const socket = [...this.sockets].at(-1)
    if (!socket) throw new Error("the server isn't connected")
    socket.write(frame({ envelope_id: ts, type: "events_api", payload }))
    return ts
  }

  /** What a thread shows, the oldest first. */
  in = (thread: string) =>
    [...this.messages.values()].filter((one) => one.ts === thread || one.thread_ts === thread).map(({ text }) => text)

  private answer(method: string, fields: URLSearchParams, body: string, authorization = "") {
    const known = method === "apps.connections.open" ? APP_TOKEN : BOT_TOKEN
    if (authorization !== `Bearer ${known}`) return { ok: false, error: "invalid_auth" }
    switch (method) {
      case "apps.connections.open":
        return { ok: true, url: this.address.replace("http", "ws") }
      case "auth.test":
        return { ok: true, team_id: "T1", team: "Alex's greenhouse", user_id: "UBOT", bot_id: "B1" }
      case "users.conversations":
        return { ok: true, channels: this.channels }
      case "conversations.info":
        return { ok: true, channel: { ...this.channels.find(({ id }) => id === fields.get("channel")), is_member: true } }
      case "conversations.members":
        return { ok: true, members: PEOPLE.map(({ id }) => id) }
      case "users.list":
        return { ok: true, members: PEOPLE }
      case "users.info":
        return { ok: true, user: PEOPLE.find(({ id }) => id === fields.get("user")) }
      case "conversations.replies": {
        const thread = fields.get("ts")
        return { ok: true, messages: [...this.messages.values()].filter((one) => one.ts === thread || one.thread_ts === thread) }
      }
      case "chat.postMessage": {
        const { channel, thread_ts, text } = JSON.parse(body)
        const ts = this.now()
        this.messages.set(ts, { channel, thread_ts, user: "UBOT", text, ts })
        return { ok: true, ts }
      }
      case "chat.update": {
        const { ts, text } = JSON.parse(body)
        this.messages.get(ts)!.text = text
        return { ok: true, ts }
      }
      case "chat.getPermalink":
        return { ok: true, permalink: `https://swarm-test.slack.com/archives/${fields.get("channel")}/p${fields.get("message_ts")}` }
      default:
        return { ok: false, error: "unknown_method" }
    }
  }
}
