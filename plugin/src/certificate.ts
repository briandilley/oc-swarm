// Recognizes a server that made its certificate itself, by the certificate's key. The person
// compares that once. From then on, every connection has to show the same key before anything
// is sent. This only changes our own requests, and nothing else in OpenCode's process.

import { createHash, X509Certificate } from "node:crypto"
import { connect as connectPlain, isIP, type Socket } from "node:net"
import { connect, type TLSSocket } from "node:tls"

import { direct } from "./direct.ts"

/** A server, and what to recognize it by if nobody else vouches for it. */
export type Server = { server: string; fingerprint?: string | undefined }

/** The server's certificate has another key than the one that the person compared. */
export class Impostor extends Error {}

/** This OpenCode has no way to check the key for each request. */
export class CannotCheck extends Error {}

/** Only Bun's `fetch` does. Others would ignore the check and send the request to anyone whose
 * certificate this computer trusts. */
export const canCheck = () => process.versions.bun !== undefined

type Shown = {
  certificate: string
  fingerprint: string
  /** Whether nobody else vouches for it. */
  selfMade: boolean
}

/** The certificates that had the right key, by server and fingerprint. A certificate may be
 * replaced, but its key stays. */
const right = new Map<string, string>()

/** Whether a request failed because of the certificate. The server never got it then. */
export function isUntrusted(error: unknown) {
  const { code, cause } = error as { code?: unknown; cause?: { code?: unknown } }
  return /CERT|LEAF_SIGNATURE/.test(String(code ?? cause?.code))
}

/** Asks a server for its certificate, whatever that is, and sends nothing. */
export function lookAt(server: string, signal?: AbortSignal) {
  return new Promise<Shown>((found, failed) => {
    const { hostname, port } = new URL(server)
    const host = hostname.replace(/^\[|\]$/g, "")
    const name = isIP(host) ? {} : { servername: host }
    const socket = connect({ host, port: Number(port || 443), ...name, rejectUnauthorized: false }, () => {
      const { raw } = socket.getPeerCertificate()
      leave()
      try {
        const shown = new X509Certificate(raw)
        const selfMade = shown.verify(shown.publicKey)
        found({ certificate: shown.toString(), fingerprint: fingerprintOf(raw), selfMade })
      } catch (error) {
        failed(error)
      }
    })
    const leave = () => {
      signal?.removeEventListener("abort", stop)
      socket.destroy()
    }
    const stop = () => {
      leave()
      failed(signal?.reason)
    }
    socket.on("error", (error) => {
      leave()
      failed(error)
    })
    socket.on("close", () => failed(new Error("the server closed the connection")))
    if (signal?.aborted) return stop()
    signal?.addEventListener("abort", stop)
  })
}

/** Connects to a server, and only succeeds once that was recognized. Nothing was sent then. Only for
 * HTTP/1.1, because the connection may go on with something else. */
export function connectTo({ server, fingerprint }: Server, signal: AbortSignal) {
  return new Promise<Socket>((found, failed) => {
    const { hostname, port, protocol } = new URL(server)
    const host = hostname.replace(/^\[|\]$/g, "")
    const secure = protocol === "https:"
    const to = { host, port: Number(port || (secure ? 443 : 80)), allowHalfOpen: true }
    const end = (settle: () => void) => {
      signal.removeEventListener("abort", stop)
      socket.off("error", refuse).off("close", closed)
      settle()
    }
    const refuse = (error: unknown) =>
      end(() => {
        // It may fail again while it goes away.
        socket.on("error", () => {})
        socket.destroy()
        failed(error)
      })
    const closed = () => refuse(new Error("the server closed the connection"))
    const stop = () => refuse(signal.reason)
    const recognized = () => end(() => found(socket))
    const secured = () => {
      const name = isIP(host) ? {} : { servername: host }
      // Said here, because the environment could turn these checks off.
      const checks = { rejectUnauthorized: !fingerprint, ALPNProtocols: ["http/1.1"] }
      const socket: TLSSocket = connect({ ...to, ...name, ...checks }, () => {
        // The other side already proved that it has the key of this certificate.
        const { raw } = socket.getPeerCertificate()
        if (fingerprint && (!raw || fingerprintOf(raw) !== fingerprint)) refuse(new Impostor())
        else recognized()
      })
      return socket
    }
    const socket = secure ? secured() : connectPlain(to, recognized)
    socket.on("error", refuse).on("close", closed)
    signal.addEventListener("abort", stop)
    if (signal.aborted) stop()
  })
}

const fingerprintOf = (certificate: Uint8Array) => {
  const key = new X509Certificate(certificate).publicKey.export({ type: "spki", format: "der" })
  return createHash("sha256").update(key).digest("hex")
}

/** Whether a proxy could get a request for this computer. OpenCode only keeps `localhost`,
 * `127.0.0.1` and `[::1]` from them, but all of 127.0.0.0/8 is this computer. */
const couldGoAstray = (server: string) => /^http:\/\/127\.(?!0\.0\.1(:|$))/.test(server)

/** Like `fetch`, but only from a server with this fingerprint if it has one. */
export async function fetchFrom({ server, fingerprint }: Server, path: string, init: RequestInit): Promise<Response> {
  const address = server + path
  if (!fingerprint) return (couldGoAstray(server) ? direct : fetch)(address, init)
  if (!canCheck()) throw new CannotCheck()
  const key = `${server} ${fingerprint}`
  for (let again = false; ; again = true) {
    let certificate = right.get(key)
    if (!certificate || again) {
      const shown = await lookAt(server, init.signal ?? undefined)
      if (shown.fingerprint !== fingerprint) throw new Impostor()
      certificate = shown.certificate
      right.set(key, certificate)
    }
    // Trusting only this certificate is what refuses all others, so its names don't matter.
    const tls = {
      ca: certificate,
      // Else NODE_TLS_REJECT_UNAUTHORIZED=0 has Bun ignore what the check says.
      rejectUnauthorized: true,
      checkServerIdentity: (_name: string, { raw }: { raw: Uint8Array }) =>
        fingerprintOf(raw) === fingerprint ? undefined : new Impostor(),
    }
    try {
      return await fetch(address, { ...init, tls } as RequestInit)
    } catch (error) {
      if (again || !isUntrusted(error)) throw error
    }
  }
}
