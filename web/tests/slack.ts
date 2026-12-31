import { createHash } from "node:crypto"
import { createServer, type Server } from "node:http"
import type { AddressInfo, Socket } from "node:net"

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
  /** What the bot wrote. */
  written: string[] = []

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

  /** Someone writes to the bot in a direct message. */
  write(user: string, text: string) {
    const ts = `${Date.now() / 1000}`
    const event = { type: "message", user, text, ts, channel: "D1", channel_type: "im" }
    const payload = { team_id: "T1", event_id: `E${ts}`, event }
    const socket = [...this.sockets].at(-1)
    if (!socket) throw new Error("the server isn't connected")
    socket.write(frame({ envelope_id: ts, type: "events_api", payload }))
  }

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
      case "chat.postMessage":
        this.written.push(JSON.parse(body).text)
        return { ok: true, ts: `${Date.now() / 1000}` }
      default:
        return { ok: false, error: "unknown_method" }
    }
  }
}
