import { type AddressInfo, connect, createServer, type Socket } from "node:net"

type Line = { client: Socket; server: Socket; dead: boolean; asked: string }

/** What is between OpenCode or a machine and the server. It can fail in the ways that a network does. */
export class Cable {
  private to: URL
  private readonly lines = new Set<Line>()
  private readonly listener = createServer((client) => this.join(client))
  /** Whether it passes things on to the server, and back. */
  private works = { there: true, back: true }
  private port = 0
  /** How long everything takes on its way, in milliseconds. */
  delay = 0
  private held: { start: string; all?: boolean; came: (letGo: () => void) => void } | undefined

  private constructor(to: URL) {
    this.to = to
  }

  static async to(address: string) {
    const cable = new Cable(new URL(address))
    await cable.plugIn()
    return cable
  }

  get url() {
    return `http://localhost:${this.port}`
  }

  private join(client: Socket) {
    const line = { client, server: connect(Number(this.to.port), "127.0.0.1"), dead: false, asked: "" }
    this.lines.add(line)
    let waits: Buffer[] | undefined
    client.on("data", (data) => {
      if (line.dead || !this.works.there) return
      const { held } = this
      const text = data.toString("latin1")
      if (/^[A-Z]+ \//.test(text)) line.asked = text
      if (held && !waits && text.startsWith(held.start)) {
        if (!held.all) this.held = undefined
        waits = []
        held.came(() => {
          for (const one of waits ?? []) line.server.write(one)
          waits = undefined
        })
      }
      if (waits) waits.push(data)
      else this.later(() => line.server.write(data))
    })
    line.server.on("data", (data) => !line.dead && this.works.back && this.later(() => client.write(data)))
    client.on("error", () => {}).on("close", () => {
      this.lines.delete(line)
      line.server.destroy()
    })
    // Nobody hears about it if the way back doesn't work.
    line.server.on("error", () => {}).on("close", () => !line.dead && this.works.back && client.end())
  }

  private later = (pass: () => void) => void (this.delay ? setTimeout(pass, this.delay) : pass())

  /** Leads new connections to another server, as if that had taken over the address. */
  leadTo(address: string) {
    this.to = new URL(address)
    for (const { client } of this.lines) client.destroy()
  }

  /** Keeps back the next request that starts like this. Returns how to let it go on, once it is there. */
  hold = (start: string) => new Promise<() => void>((came) => void (this.held = { start, came }))

  /** The same for all of them, until it's told to let them go. */
  holdAll(start: string) {
    const waiting: (() => void)[] = []
    this.held = { start, all: true, came: (letGo) => waiting.push(letGo) }
    return () => {
      this.held = undefined
      for (const letGo of waiting) letGo()
    }
  }

  /** Nothing arrives any more, and no connection ends. */
  silence = () => void (this.works = { there: false, back: false })
  /** Requests arrive, but no answers. */
  loseAnswers = () => void (this.works = { there: true, back: false })

  /** Only the connections that asked for this last stay silent from now on. */
  deafen(start: string) {
    for (const line of this.lines) if (line.asked.startsWith(start)) line.dead = true
  }

  /** As in another network: only new connections work, and older ones stay silent. */
  change() {
    for (const line of this.lines) line.dead = true
    this.works = { there: true, back: true }
  }

  /** Works again, whatever a test did to it. */
  async repair() {
    this.held = undefined
    if (!this.works.there || !this.works.back) this.change()
    if (!this.listener.listening) await this.plugIn()
  }

  /** Ends every connection and refuses new ones, as while a server restarts. */
  async unplug() {
    const closed = new Promise((done) => this.listener.close(done))
    for (const { client } of this.lines) client.destroy()
    await closed
  }

  plugIn = () => new Promise<void>((ready) => {
    this.listener.listen(this.port, "127.0.0.1", () => {
      this.port = (this.listener.address() as AddressInfo).port
      this.works = { there: true, back: true }
      ready()
    })
  })

  async stop() {
    if (this.listener.listening) await this.unplug()
  }
}
