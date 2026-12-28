// How this daemon and its worker reach each other. In a container of its own, that is over ports
// there. Where others use the same computer, everyone could open those. So then both ways are
// sockets in this daemon's home folder, which nobody else can open. The worker's helper names them.

import { chmodSync, mkdirSync, rmSync } from "node:fs"
import type http from "node:http"
import type net from "node:net"
import { dirname } from "node:path"

/** Where this daemon answers the worker. */
const OWN = process.env.SWARM_AGENT_SOCKET
/** Where the worker answers this daemon. Programs in sandboxes get this name too. */
const WORKERS = OWN && process.env.SWARM_LOGINS

export function listen(server: http.Server, ready: () => void) {
  if (!OWN) return void server.listen(Number(process.env.PORT), "127.0.0.1", ready)
  const folder = dirname(OWN)
  mkdirSync(folder, { recursive: true, mode: 0o700 })
  // Also if it was there before.
  chmodSync(folder, 0o700)
  // The last daemon leaves it there.
  rmSync(OWN, { force: true })
  server.listen(OWN, ready)
}

/** What to connect to, to have the worker lead to a sandbox. */
export function toWorker(): net.NetConnectOpts {
  if (WORKERS) return { path: WORKERS }
  const proxy = new URL(process.env.http_proxy ?? "http://127.0.0.1")
  return { host: proxy.hostname, port: Number(proxy.port) }
}

/** The same for a request to a name that only the worker knows. Otherwise Node itself asks the proxy. */
export const through = (host: string, path: string): http.RequestOptions =>
  WORKERS ? { socketPath: WORKERS, agent: false, host, path: `http://${host}${path}` } : { host, path }
