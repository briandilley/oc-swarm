import { mkdtemp, rm } from "node:fs/promises"
import { createServer as createWebServer, type ServerResponse } from "node:http"
import { createServer, type Server, type Socket } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"

/** Stands in for the container for phones, where a proxy is what matters. Everyone's OpenCode there only
 * has events. See `crates/phones/src/lib.rs` for what it and the server say. */
export class PhonesContainer {
  private readonly events = new Set<ServerResponse>()
  private readonly open = new Set<Socket>()
  private readonly openCode = createWebServer((_, response) => {
    this.events.add(response)
    response.writeHead(200, { "content-type": "text/event-stream" })
    response.write("data: 1\n\n")
  })
  private listener?: Server

  private constructor(private readonly folder: string) {}

  static async start() {
    const container = new PhonesContainer(await mkdtemp(join(tmpdir(), "phones-")))
    container.listener = createServer((socket) => container.hear(socket))
    await new Promise<void>((ready) => container.listener!.listen(container.socket, ready))
    return container
  }

  get socket() {
    return join(this.folder, "keeper.sock")
  }

  private hear(socket: Socket) {
    this.open.add(socket)
    socket.on("close", () => this.open.delete(socket)).on("error", () => {})
    socket.once("data", (line) => {
      const { ask } = JSON.parse(line.toString()) as { ask: string }
      const answer = (what: object) => socket.write(`${JSON.stringify(what)}\n`)
      if (ask === "about") answer({ answer: "about", openCode: "2.6.7", most: 6, running: [] })
      if (ask === "forget" || ask === "keep") answer({ answer: "done" })
      if (ask !== "open") return
      answer({ answer: "opened", password: "only the server knows this", machines: "/people/1/machines" })
      this.openCode.emit("connection", socket)
    })
  }

  /** To every phone that listens. */
  say(event: string) {
    for (const response of this.events) response.write(event)
  }

  async stop() {
    for (const socket of this.open) socket.destroy()
    await new Promise((done) => this.listener!.close(done))
    await rm(this.folder, { recursive: true })
  }
}
