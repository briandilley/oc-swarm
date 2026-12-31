// Ports of the person's sandboxes on their own computer, while OpenCode is open. Each connection
// that a program here makes to one gets its own connection to the server, which passes on every byte.
// Only programs on this computer can reach these ports, but all of them can.

import { type AddressInfo, connect, createServer, type Server as Listener, type Socket } from "node:net"
import { connect as connectSecurely } from "node:tls"

import type { Account } from "./account.ts"
import { connectTo } from "./certificate.ts"
import { Pace, type Link } from "./link.ts"
import { type Access, ask, HAS_PORTS, Problem, VERSION, VERSION_HEADER, whereIs } from "./server.ts"
import { safe } from "./text.ts"

/** Something in a sandbox that waits for connections. */
export type Listening = { number: number; command: string }
/** A port that is open here now. */
export type Forwarded = {
  id: string
  sandbox: string
  port: number
  /** Its number on this computer. */
  local: number
  /** Where the person finds it, such as `127.0.0.1:3000`. */
  address: string
  /** Why the last connection didn't get through, if so. The next one tries again. */
  problem: string
}
type Outside = {
  link: Link
  load: () => Promise<Account | undefined>
  request: <T>(account: Account, ask: (access: Access) => Promise<T>) => Promise<T>
  /** Tells the person that a port closed without them. */
  tell: (title: string, why: string) => void
}

/** Nothing else on the network can reach this address. */
export const HERE = "127.0.0.1"
/** What the server calls a connection that passes on raw bytes. */
const RAW = "swarm-forward"
/** The server answers after 20 seconds if nothing happened. */
const PATIENCE_FOR_END = 30_000
/** The server waits for a place, and then for the sandbox. */
const PATIENCE_FOR_PROGRAM = 40_000
const PATIENCE_FOR_PAGE = 5_000
/** `HTTP/1.1 200` */
const LONGEST_STATUS = 12
const LONGEST_WAIT = 15_000
const LONGEST_HEAD = 64 * 1024
/** Finds out whether the server is still there while nothing happens. */
const QUIET = 30_000

/** The programs in a sandbox that wait for connections. */
export const listening = (access: Access, sandbox: string) =>
  ask<{ ports: Listening[]; more: boolean }>(access, "GET", `/sandboxes/${encodeURIComponent(sandbox)}/ports`, { oldest: HAS_PORTS })

/** What the person calls this computer. Browsers send the swarm's cookies to every port of its host,
 * and the server refuses those, so this is another host. */
const nameHere = (server: string) => (new URL(server).hostname === HERE ? "localhost" : HERE)

const at = (id: string) => `/forwards/${encodeURIComponent(id)}`

/** Why a port ended if the server can't say it, by its answer. */
const ENDED: Record<number, string> = {
  401: "This device was signed out.",
  404: "The server doesn't know it any more, for example because it restarted.",
}

type Open = Forwarded & { account: Account; listener: Listener; sockets: Set<Socket>; left: AbortController }

const show = ({ id, sandbox, port, local, address, problem }: Open): Forwarded => ({ id, sandbox, port, local, address, problem })

export class Forwards {
  private readonly outside: Outside
  private readonly all = new Map<string, Open>()

  constructor(outside: Outside) {
    this.outside = outside
  }

  /** What is open now. */
  now = (): Forwarded[] =>
    [...this.all.values()].map(show)

  /** Opens a port of a sandbox here, whether something listens there yet or not. */
  async open(sandbox: string, port: number): Promise<Forwarded> {
    const account = await this.outside.load()
    if (!account) throw new Problem("This device isn't signed in to a swarm.", 401)
    const path = `/sandboxes/${encodeURIComponent(sandbox)}/forwards`
    const { id } = await this.outside.request(account, (access) => ask<{ id: string }>(access, "POST", path, { body: { port }, oldest: HAS_PORTS }))
    const sockets = new Set<Socket>()
    const listener = createServer({ allowHalfOpen: true, pauseOnConnect: true }, (local) => void this.pass(one, local))
    const one: Open = { id, sandbox, port, local: 0, address: "", problem: "", account, listener, sockets, left: new AbortController() }
    try {
      one.local = await listen(listener, port)
      one.address = `${nameHere(account.server)}:${one.local}`
    } catch {
      this.forget(one)
      throw new Problem("This computer has no port left for it.")
    }
    // Something that goes wrong later ends one connection, and not OpenCode.
    listener.on("error", () => {})
    this.all.set(id, one)
    void this.watch(one)
    return show(one)
  }

  /** Cuts everything that goes through it. */
  close(id: string) {
    const one = this.all.get(id)
    if (!one) return
    this.end(one)
    this.forget(one)
  }

  closeAll = () => [...this.all.keys()].forEach((id) => this.close(id))

  private end(one: Open) {
    this.all.delete(one.id)
    one.left.abort()
    one.listener.close()
    for (const socket of one.sockets) socket.destroy()
  }

  /** Has the server forget it. If that doesn't arrive, it still only works for this device. */
  private forget = ({ id, account }: Open) =>
    void this.outside.request(account, (access) => ask<void>(access, "DELETE", at(id))).catch(() => {})

  /** Closes it here too once the server did. */
  private async watch(one: Open) {
    const pace = new Pace(this.outside.link, 0, LONGEST_WAIT)
    const { signal } = one.left
    let worked = true
    while (!signal.aborted) {
      await pace.rest(worked, signal)
      if (signal.aborted) return
      let because: string
      try {
        const state = await this.outside.request(one.account, (access) =>
          ask<{ open: boolean; because?: string | null }>(access, "GET", at(one.id), { signal, patience: PATIENCE_FOR_END }),
        )
        worked = true
        if (state.open) continue
        because = state.because ?? "The server closed it."
      } catch (error) {
        worked = false
        if (!(error instanceof Problem) || error.passes) continue
        because = ENDED[error.status] ?? error.message
      }
      if (signal.aborted) return
      this.end(one)
      this.outside.tell(`Port ${one.port} is closed`, because)
    }
  }

  private async pass(one: Open, local: Socket) {
    const left = new AbortController()
    keep(one.sockets, local)
    local.on("error", () => local.destroy())
    local.on("close", () => left.abort())
    try {
      const signal = AbortSignal.any([left.signal, one.left.signal, AbortSignal.timeout(PATIENCE_FOR_PROGRAM)])
      const { server, first } = await reach(one.account, one.id, signal)
      keep(one.sockets, server)
      join(local, server)
      if (first.length) local.write(first)
      one.problem = ""
    } catch (error) {
      const gone = left.signal.aborted || one.left.signal.aborted
      local.destroy()
      if (!gone) one.problem = error instanceof Problem ? error.message : "Can't reach the server."
    }
  }
}

function keep(sockets: Set<Socket>, socket: Socket) {
  sockets.add(socket)
  socket.on("close", () => sockets.delete(socket))
}

/** Passes everything on in both directions. Each ends by itself, because some programs only answer
 * once they have heard everything. */
function join(local: Socket, server: Socket) {
  for (const [from, to] of [[local, server], [server, local]] as const) {
    from.on("error", () => to.destroy())
    // What arrived before a usual end still has to get there.
    from.on("close", () => from.readableEnded || to.destroy())
    from.pipe(to)
  }
  if (local.destroyed) server.destroy()
}

/** Listens at the same port as in the sandbox, or at another one if something here has that. */
async function listen(listener: Listener, port: number) {
  for (const wanted of (await isUsed(port)) ? [0] : [port, 0]) {
    const listens = await new Promise<boolean>((done) => {
      const failed = () => done(false)
      listener.once("error", failed)
      listener.listen(wanted, HERE, () => {
        listener.off("error", failed)
        done(true)
      })
    })
    if (listens) return (listener.address() as AddressInfo).port
  }
  throw new Error("no port")
}

/** Some systems let two programs listen at the same port, if one listens at every address. Then the
 * person would get to the sandbox instead of their own program. */
async function isUsed(port: number) {
  const answers = [HERE, "::1"].map(
    (host) =>
      new Promise<boolean>((done) => {
        const socket = connect({ host, port, timeout: 1_000 })
        const say = (answers: boolean) => () => {
          socket.destroy()
          done(answers)
        }
        socket.on("connect", say(true)).on("timeout", say(true)).on("error", say(false))
      }),
  )
  return (await Promise.all(answers)).includes(true)
}

/** What a browser would have to speak with whatever answers at a port that is open here, or nothing if that is no website. */
export async function websiteAt(local: number): Promise<"http" | "https" | undefined> {
  const status = await firstAnswer(local)
  // Some servers that want HTTPS close without a word, and others say that this was a bad request.
  if (status !== "none" && status !== "400") return "http"
  if (await speaksTls(local)) return "https"
  return status === "400" ? "http" : undefined
}

/** Asks for the first page as a browser would, but without cookies. Only looks at how the answer begins, and keeps nothing
 * of it. Development servers can take long at first, which also counts as an answer. */
const firstAnswer = (local: number) =>
  new Promise<"none" | "slow" | (string & {})>((done) => {
    const socket = connect({ host: HERE, port: local })
    let start = ""
    const end = (late = false) => {
      socket.destroy()
      done(late ? "slow" : (/^HTTP\/1\.[01] (\d{3})/.exec(start)?.[1] ?? "none"))
    }
    socket.setTimeout(PATIENCE_FOR_PAGE, () => end(!start))
    socket.on("error", () => {}).on("close", () => end())
    socket.on("data", (part) => {
      start += part.toString("latin1", 0, LONGEST_STATUS)
      if (start.length >= LONGEST_STATUS) end()
    })
    socket.write(`GET / HTTP/1.1\r\nHost: ${HERE}:${local}\r\nConnection: close\r\n\r\n`)
  })

/** Greets it, and hangs up. Any certificate will do, because nothing goes there. Says nothing of HTTP, because the server
 * refuses whoever does that. */
const speaksTls = (local: number) =>
  new Promise<boolean>((done) => {
    const end = (speaks: boolean) => {
      socket.destroy()
      done(speaks)
    }
    const socket = connectSecurely({ host: HERE, port: local, rejectUnauthorized: false }, () => end(true))
    socket.setTimeout(PATIENCE_FOR_PAGE, () => end(false))
    socket.on("error", () => end(false)).on("close", () => end(false))
  })

/** A connection to the program, and what already arrived from there. */
async function reach(access: Access, id: string, signal: AbortSignal) {
  const to = whereIs(access)
  const server = await connectTo(to, signal)
  try {
    const request = [
      `GET /api/device${at(id)}/connection HTTP/1.1`,
      `Host: ${new URL(to.server).host}`,
      `Authorization: Bearer ${access.token}`,
      `${VERSION_HEADER}: ${VERSION}`,
      "Connection: Upgrade",
      `Upgrade: ${RAW}`,
    ]
    server.write(`${request.join("\r\n")}\r\n\r\n`)
    const [head, first] = await until(server, signal, (all) => {
      const end = all.indexOf("\r\n\r\n")
      return end < 0 ? undefined : ([all.toString("latin1", 0, end), all.subarray(end + 4)] as const)
    })
    const status = Number(/^HTTP\/1\.1 (\d{3})/.exec(head)?.[1])
    if (status !== 101) throw new Problem(await why(server, signal, head, first), status || 0)
    server.setKeepAlive(true, QUIET)
    return { server, first }
  } catch (error) {
    server.destroy()
    throw error
  }
}

/** The server's own words about what is wrong, such as that nothing answers in the sandbox. */
async function why(server: Socket, signal: AbortSignal, head: string, first: Buffer) {
  const length = Number(/^content-length: *(\d+)/im.exec(head)?.[1])
  if (length > 0 && length < LONGEST_HEAD) {
    const text = await until(server, signal, (all) => (all.length < length ? undefined : all.toString("utf8", 0, length)), first)
    try {
      const { error } = JSON.parse(text)
      if (typeof error === "string") return safe(error) as string
    } catch {}
  }
  return "The server gave an unexpected answer."
}

/** Reads until `find` has what it looks for in everything after `all`, and then no further. */
function until<T>(from: Socket, signal: AbortSignal, find: (all: Buffer) => T | undefined, all: Buffer = Buffer.alloc(0)) {
  return new Promise<T>((done, failed) => {
    let reads = true
    const end = (settle: () => void) => {
      reads = false
      from.off("data", read).off("close", closed).off("error", closed).off("end", closed)
      signal.removeEventListener("abort", stop)
      from.pause()
      settle()
    }
    const read = (part: Buffer) => {
      all = Buffer.concat([all, part])
      const found = find(all)
      if (found !== undefined) end(() => done(found))
      else if (all.length > LONGEST_HEAD) closed()
    }
    const closed = () => end(() => failed(new Problem("The server closed the connection.")))
    const stop = () => end(() => failed(signal.reason))
    from.on("data", read).on("close", closed).on("error", closed).on("end", closed)
    signal.addEventListener("abort", stop)
    if (signal.aborted) return stop()
    // It may be all there already.
    read(Buffer.alloc(0))
    if (reads) from.resume()
  })
}
