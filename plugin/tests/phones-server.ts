import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http"

import type { Entry } from "../src/conversation.ts"
import { VERSION } from "../src/server.ts"

type Remote = {
  id: string
  title: string
  machineId: string
  machineName: string
  aiConnectionId: string
  model: string
  state: string
  stopping: boolean
  problem: null
  stoppedBecause: null
  endedBecause: null
  offline: boolean
  behind: boolean
  activeAt: string
  waiting: { id: string; text: string }[]
  answered: []
}

/**
 * Stands in for what the swarm's server says to the OpenCode of one person in the container for phones. Its agents
 * do what a test tells them.
 */
export class PhonesServer {
  readonly machines = [
    { id: "m-1", name: "Linux Containers", system: "linux", state: "online", unavailable: null, personal: [{ id: "s-1", unavailable: null }] },
    { id: "m-2", name: "Büro", system: "linux", state: "online", unavailable: null, personal: [{ id: "s-2", unavailable: null }] },
    // Its person never set it up.
    { id: "m-3", name: "Attic", system: "linux", state: "online", unavailable: null, personal: [] as { id: string; unavailable: null }[] },
  ]
  readonly sessions: Remote[] = []
  /** What was asked here that changes something. */
  readonly asked: { path: string; body: any }[] = []
  /** Sessions that the server can't read just now. */
  readonly broken = new Set<string>()
  /** Whether stops get lost on their way. */
  losesStops = false
  /** Everything that was asked, to see that nothing else is needed. */
  readonly paths = new Set<string>()
  private readonly entries = new Map<string, Entry[]>()
  private readonly listening = new Map<string, Set<ServerResponse>>()
  private readonly prompts = new Map<string, string>()
  private readonly server: Server
  private clock = Date.parse("2026-12-01T00:00:00Z")

  constructor(socket: string) {
    this.server = createServer((request, response) => void this.answer(request, response).catch((error) => response.destroy(error)))
    this.server.listen(socket)
  }

  close() {
    this.server.closeAllConnections()
    this.server.close()
  }

  /** A session that someone started elsewhere, with one turn that is over. */
  start(id: string, more: Partial<Remote> = {}, machine = this.machines[0]!) {
    const session: Remote = {
      id,
      title: `About ${id}`,
      machineId: machine.id,
      machineName: machine.name,
      aiConnectionId: "work",
      model: "large",
      state: "idle",
      stopping: false,
      problem: null,
      stoppedBecause: null,
      endedBecause: null,
      offline: false,
      behind: false,
      activeAt: "",
      waiting: [],
      answered: [],
      ...more,
    }
    this.sessions.unshift(session)
    this.entries.set(id, [])
    this.touch(session)
    return session
  }

  private touch(session: Remote) {
    session.activeAt = new Date((this.clock += 60_000)).toISOString()
  }

  /** Something happens in a session. */
  happens(id: string, ...entries: Entry[]) {
    const session = this.sessions.find((one) => one.id === id)!
    const all = this.entries.get(id)!
    for (const entry of entries) {
      const numbered = { number: all.length + 1, ...entry }
      all.push(numbered)
      if (entry.type === "started") session.state = "working"
      if (entry.type === "asks") session.state = "asking"
      if (entry.type === "settled") session.state = "working"
      if (entry.type === "ended") session.state = "idle"
      for (const one of this.listening.get(id) ?? []) one.write(`${JSON.stringify(numbered)}\n`)
    }
    this.touch(session)
  }

  /** One whole turn. */
  turn(id: string, prompt: string, answer: string) {
    const name = `${id}-${this.entries.get(id)!.length}`
    this.happens(id, { type: "prompt", id: name, text: prompt }, { type: "started" }, { type: "text", id: `text-${name}`, text: answer }, { type: "ended" })
  }

  private async answer(request: IncomingMessage, response: ServerResponse) {
    const url = new URL(request.url!, "http://swarm")
    const path = url.pathname.replace("/api/device", "")
    const parts: Buffer[] = []
    for await (const part of request) parts.push(part)
    const sent = Buffer.concat(parts)
    const isFile = path.startsWith("/prompt-files/")
    const body = isFile ? sent.toString() : sent.length > 0 && JSON.parse(sent.toString())
    response.setHeader("swarm-device-version", VERSION)
    const say = (what?: unknown, status = what === undefined ? 204 : 200) => {
      response.statusCode = status
      response.end(what === undefined ? undefined : JSON.stringify(what))
    }
    this.paths.add(`${request.method} ${path.replace(/(sessions|prompts|questions|prompt-files)\/[^/]+/g, "$1/…")}`)
    if (request.headers.authorization) return say({ error: "nobody has a token here" }, 400)
    if (request.method !== "GET") this.asked.push({ path, body })
    const [, kind, id = "", what, question] = path.split("/")
    const session = this.sessions.find((one) => one.id === id)
    if (isFile) return say()
    if (path === "/address") return say({ address: "https://swarm.example" })
    if (path === "/machines") return say(this.machines)
    if (path === "/ai-connections") return say([{ id: "work", name: "Work" }])
    if (kind === "ai-connections") return say([{ id: "large", name: "Large" }, { id: "small", name: "Small" }])
    if (path === "/questions") return say([])
    if (path === "/sessions" && request.method === "GET") return say(this.sessions)
    if (path === "/sessions") {
      const machine = this.machines.find((one) => one.id === body.machineId)!
      const started = this.start(`new-${this.sessions.length}`, { title: "", state: "working", model: body.model }, machine)
      this.take(started.id, body.promptId, body.text)
      return say({ id: started.id })
    }
    if (kind === "prompts") return this.prompts.has(id) ? say({ sessionId: this.prompts.get(id), entryId: id }) : say({ error: "no" }, 404)
    if (!session) return say({ error: "This session doesn't exist." }, 404)
    if (!what) return say(session)
    if (what === "prompts") {
      this.take(id, body.id, body.text)
      return say()
    }
    if (what === "stop" && this.losesStops) return void request.socket.destroy()
    if (what === "stop") {
      if (session.state !== "idle") this.happens(id, { type: "ended", stopped: true })
      return say({ ends: null })
    }
    if (what === "questions") {
      this.happens(id, { type: "settled", id: question!, answer: body.answer })
      return say()
    }
    if (what !== "entries") return say({ error: "not here" }, 404)
    if (this.broken.has(id)) return say({ error: "It doesn't work just now." }, 500)
    for (const entry of this.entries.get(id)!.filter(({ number }) => number! > Number(url.searchParams.get("after"))))
      response.write(`${JSON.stringify(entry)}\n`)
    response.write(`${JSON.stringify({ type: "ready" })}\n`)
    const all = this.listening.get(id) ?? new Set()
    this.listening.set(id, all.add(response))
    response.on("close", () => all.delete(response))
  }

  private take(session: string, id: string, text: string) {
    if (this.prompts.has(id)) return
    this.prompts.set(id, session)
    this.happens(session, { type: "prompt", id, text }, { type: "started" })
  }
}
