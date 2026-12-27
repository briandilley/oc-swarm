// Requests to the swarm's server. They carry a token, so they only go to the exact
// address that the person entered, and never unencrypted to another computer.

const PATIENCE = 10_000

export type Machine = {
  id: string
  name: string
  system: "linux" | "windows" | "macos"
  state: "online" | "draining" | "offline"
  /** Why nothing new can run there, if so. */
  unavailable: string | null
}
export type Started = { code: string; secret: string; expiresInSeconds: number; askEverySeconds: number }
export type Progress =
  | { state: "waiting" | "refused" | "gone" }
  | { state: "approved"; token: string; username: string }

/** Something to tell the person, in words they can act on. */
export class Problem extends Error {
  /** What the server answered, or 0 if it didn't. */
  readonly status: number
  constructor(message: string, status = 0) {
    super(message)
    this.status = status
  }
  /** Whether the same request may work later. */
  get passes() {
    return this.status === 0 || this.status >= 500
  }
}

/** Reads the address that a person typed. */
export function parseAddress(text: string): string {
  const typed = text.trim()
  const complete = typed.includes("://") ? typed : `${isThisComputer(`http://${typed}`) ? "http" : "https"}://${typed}`
  if (!URL.canParse(complete)) throw new Problem("That isn't an address. Enter one like https://swarm.example.")
  const url = new URL(complete)
  if (url.protocol !== "https:" && !(url.protocol === "http:" && isThisComputer(complete)))
    throw new Problem("Use an address that starts with https://, unless the server is on this computer.")
  if (url.username || url.password || url.pathname !== "/" || url.search || url.hash)
    throw new Problem("Leave out everything after the server's name and port.")
  return url.origin
}

function isThisComputer(address: string) {
  if (!URL.canParse(address)) return false
  const { hostname } = new URL(address)
  return hostname === "localhost" || hostname === "[::1]" || /^127\.\d+\.\d+\.\d+$/.test(hostname)
}

export const start = (server: string, name: string) => ask<Started>(server, "POST", "/start", { body: { name } })
export const progress = (server: string, secret: string) => ask<Progress>(server, "POST", "/token", { body: { secret } })
export const machines = (server: string, token: string) => ask<Machine[]>(server, "GET", "/machines", { token })
export const signOut = (server: string, token: string) => ask<void>(server, "POST", "/sign-out", { token })

async function ask<T>(server: string, method: string, path: string, options: { token?: string; body?: object }) {
  const headers: Record<string, string> = {}
  if (options.token) headers.authorization = `Bearer ${options.token}`
  if (options.body) headers["content-type"] = "application/json"
  let response: Response
  let answer: unknown
  try {
    response = await fetch(`${server}/api/device${path}`, {
      method,
      headers,
      body: options.body && JSON.stringify(options.body),
      // Following one could send the token somewhere else.
      redirect: "error",
      signal: AbortSignal.timeout(PATIENCE),
    })
    answer = response.status === 204 ? undefined : JSON.parse(await response.text())
  } catch (error) {
    if (error instanceof SyntaxError) throw new Problem(`${server} doesn't answer like a swarm server. Check the address.`)
    throw new Problem(`Can't reach ${server}. Your local work isn't affected.`)
  }
  if (response.ok) return answer as T
  const reason = (answer as { error?: unknown } | null)?.error
  throw new Problem(typeof reason === "string" ? reason : "The server gave an unexpected answer.", response.status)
}
