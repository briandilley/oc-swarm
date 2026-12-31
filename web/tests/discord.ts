import { createHash } from "node:crypto"
import { createServer, type Server } from "node:http"
import type { AddressInfo, Socket } from "node:net"

export const TOKEN = "MTAw.planted.discord-bot-token"
export const HOME = "200000000000000001"
export const ALEX = "300000000000000001"
export const RILEY = "300000000000000002"

const BOT = "100000000000000001"
const APP = "100000000000000002"
const TEAM = "600000000000000001"
const DIRECT = "500000000000000001"
const VIEW = 1 << 10
/** All that a bot needs. */
const NEEDED = "309237746688"

const user = (id: string, name: string) => ({ id, username: name.toLowerCase(), global_name: name })
const member = (id: string, name: string) => ({ user: user(id, name), nick: null, roles: id === BOT ? ["9"] : [], pending: false })

/** One whole text for a web socket. */
function frame(what: object) {
  const text = Buffer.from(JSON.stringify(what))
  const size = text.length < 126 ? [text.length] : [126, text.length >> 8, text.length & 255]
  return Buffer.concat([Buffer.from([0x81, ...size]), text])
}

/** As much of Discord as the pages need. `crates/server/tests/support/discord.rs` has the rest. */
export class Discord {
  private server?: Server
  private readonly sockets = new Set<Socket>()
  private count = 0
  address = ""
  reads = false
  isPublic = false
  isInServer = false
  private readonly members = [member(BOT, "Fern"), member(ALEX, "Alex"), member(RILEY, "Riley")]
  private readonly roles = [
    { id: HOME, name: "@everyone", permissions: String(VIEW) },
    { id: TEAM, name: "Greenhouse team", permissions: "0" },
    { id: "9", name: "Fern", permissions: NEEDED, tags: { bot_id: BOT } },
  ]
  private readonly channels = [
    { id: "400000000000000001", name: "greenhouse", type: 0, guild_id: HOME, permission_overwrites: [] },
    {
      id: "400000000000000002",
      name: "orders",
      type: 0,
      guild_id: HOME,
      permission_overwrites: [
        { id: HOME, type: 0, allow: "0", deny: String(VIEW) },
        { id: TEAM, type: 0, allow: String(VIEW), deny: "0" },
        { id: "9", type: 0, allow: String(VIEW), deny: "0" },
      ],
    },
  ]

  static async start() {
    const discord = new Discord()
    const server = createServer((request, response) => {
      const url = new URL(request.url!, discord.address)
      request.resume().on("end", () => {
        const [status, answer] = discord.answer(url.pathname.replace("/api/v10/", ""), url.searchParams, request.headers.authorization)
        response.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(answer))
      })
    })
    server.on("upgrade", (request, socket: Socket) => {
      discord.sockets.add(socket)
      socket.on("error", () => {}).on("close", () => discord.sockets.delete(socket))
      const key = `${request.headers["sec-websocket-key"]}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`
      const accept = createHash("sha1").update(key).digest("base64")
      socket.write(`HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-accept: ${accept}\r\n\r\n`)
      // Longer than a test, so the server never waits for an answer to its signs of life.
      socket.write(frame({ op: 10, d: { heartbeat_interval: 3_600_000 } }))
      // It says who it is, and nothing else after that matters here.
      socket.once("data", () => {
        const resume_gateway_url = discord.address.replace("http", "ws").replace("/api/v10/", "/")
        discord.tell(socket, "READY", { session_id: "s", resume_gateway_url })
        discord.tell(socket, "GUILD_CREATE", discord.home())
      })
    })
    await new Promise<void>((listening) => server.listen(0, "127.0.0.1", listening))
    discord.server = server
    discord.address = `http://127.0.0.1:${(server.address() as AddressInfo).port}/api/v10/`
    return discord
  }

  async stop() {
    for (const socket of this.sockets) socket.destroy()
    this.server?.closeAllConnections()
    await new Promise((closed) => this.server?.close(closed))
  }

  private tell(socket: Socket, t: string, d: object) {
    socket.write(frame({ op: 0, s: ++this.count, t, d }))
  }

  private home() {
    return { id: HOME, name: "Alex's greenhouse", owner_id: "1", roles: this.roles, channels: this.channels, threads: [], members: [this.members[0]] }
  }

  private id() {
    return String((BigInt(Date.now() - 1_420_070_400_000) << 22n) + BigInt(++this.count))
  }

  /** Someone writes to the bot in a direct message. */
  write(author: string, content: string) {
    const socket = [...this.sockets].at(-1)
    if (!socket) throw new Error("the server isn't connected")
    const by = this.members.find((one) => one.user.id === author)!.user
    this.tell(socket, "MESSAGE_CREATE", { id: this.id(), channel_id: DIRECT, type: 0, author: by, content, attachments: [], mentions: [], mention_roles: [] })
  }

  private answer(path: string, fields: URLSearchParams, authorization = ""): [number, unknown] {
    if (authorization !== `Bot ${TOKEN}`) return [401, { message: "401: Unauthorized", code: 0 }]
    const [first, id, ...rest] = path.split("/")
    switch (path) {
      case "users/@me":
        return [200, user(BOT, "Fern")]
      case "applications/@me":
        return [200, { id: APP, flags: this.reads ? 1 << 19 : 0, bot_public: this.isPublic, interactions_endpoint_url: null }]
      case "users/@me/guilds":
        return [200, this.isInServer ? [{ id: HOME, name: "Alex's greenhouse", permissions: NEEDED }] : []]
      case "gateway/bot":
        return [200, { url: this.address.replace("http", "ws").replace("/api/v10/", "/"), shards: 1, session_start_limit: { remaining: 1000, reset_after: 0 } }]
      case `guilds/${HOME}`:
        return [200, { ...this.home(), features: [], approximate_member_count: 1200 }]
      case `guilds/${HOME}/channels`:
        return [200, this.channels]
      case `guilds/${HOME}/roles`:
        return [200, this.roles]
      case `guilds/${HOME}/roles/member-counts`:
        return [200, { [TEAM]: 12 }]
      case `guilds/${HOME}/members/search`:
        return [200, this.members.filter(({ user }) => user.username.startsWith(fields.get("query")!.toLowerCase()))]
    }
    const channel = first === "channels" && this.channels.find((one) => one.id === id)
    if (channel && !rest.length) return [200, channel]
    if (first === "channels" && rest[0] === "messages") return [200, { id: this.id(), channel_id: id }]
    const known = first === "guilds" && rest[0] === "members" && this.members.find((one) => one.user.id === rest[1])
    return known ? [200, known] : [404, { message: "Unknown", code: 10_000 }]
  }
}
