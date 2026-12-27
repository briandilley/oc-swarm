// Recognizes a server that made its certificate itself, by the certificate's key. The person
// compares that once. From then on, every connection has to show the same key before anything
// is sent. This only changes our own requests, and nothing else in OpenCode's process.

import { createHash, X509Certificate } from "node:crypto"
import { isIP } from "node:net"
import { connect } from "node:tls"

/** A server, and what to recognize it by if nobody else vouches for it. */
export type Server = { server: string; fingerprint?: string | undefined }

/** The server's certificate has another key than the one that the person compared. */
export class Impostor extends Error {}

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

const fingerprintOf = (certificate: Uint8Array) => {
  const key = new X509Certificate(certificate).publicKey.export({ type: "spki", format: "der" })
  return createHash("sha256").update(key).digest("hex")
}

/** Like `fetch`, but only from a server with this fingerprint if it has one. */
export async function fetchFrom({ server, fingerprint }: Server, path: string, init: RequestInit): Promise<Response> {
  const address = server + path
  if (!fingerprint) return fetch(address, init)
  const key = `${server} ${fingerprint}`
  for (let again = false; ; again = true) {
    let certificate = right.get(key)
    if (!certificate || again) {
      const shown = await lookAt(server, init.signal ?? undefined)
      if (shown.fingerprint !== fingerprint) throw new Impostor()
      certificate = shown.certificate
      right.set(key, certificate)
    }
    // Bun, which runs OpenCode, reads this from each request. Trusting only this certificate
    // is what refuses all others, so its names don't matter. Anything else that runs this file
    // ignores it, and then refuses the certificate.
    const tls = {
      ca: certificate,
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
