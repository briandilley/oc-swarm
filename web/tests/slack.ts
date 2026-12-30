import { createHash } from "node:crypto"
import { createServer, type Server } from "node:http"
import type { AddressInfo, Socket } from "node:net"

export const APP_TOKEN = "xapp-1-planted-app-token"
export const BOT_TOKEN = "xoxb-planted-bot-token"

/** As much of Slack as the page needs. `crates/server/tests/support/slack.rs` has the rest. */
export class Slack {
  private server?: Server
  private readonly sockets = new Set<Socket>()
  address = ""
  channels = [
    { id: "C1", name: "greenhouse", is_ext_shared: false },
    { id: "C2", name: "with-customers", is_ext_shared: true },
  ]

  static async start() {
    const slack = new Slack()
    const server = createServer((request, response) => {
      const url = new URL(request.url!, slack.address)
      const answer = slack.answer(url.pathname.replace("/api/", ""), url.searchParams, request.headers.authorization)
      response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(answer))
    })
    server.on("upgrade", (request, socket: Socket) => {
      slack.sockets.add(socket)
      socket.on("error", () => {}).on("close", () => slack.sockets.delete(socket))
      const key = `${request.headers["sec-websocket-key"]}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`
      const accept = createHash("sha1").update(key).digest("base64")
      socket.write(`HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-accept: ${accept}\r\n\r\n`)
      const hello = Buffer.from(JSON.stringify({ type: "hello" }))
      // One whole text, which is short enough for this.
      socket.write(Buffer.concat([Buffer.from([0x81, hello.length]), hello]))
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

  private answer(method: string, fields: URLSearchParams, authorization = "") {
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
        return { ok: true, members: ["UBOT", "U1"] }
      case "users.list":
        return { ok: true, members: ["alex", "riley"].map((name, n) => ({ id: `U${n}`, name })) }
      case "users.info":
        return { ok: true, user: { id: fields.get("user"), name: "riley" } }
      default:
        return { ok: false, error: "unknown_method" }
    }
  }
}
