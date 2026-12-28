import { request } from "node:http"
import { Readable } from "node:stream"

/**
 * Sends a request to exactly this address, on a connection of its own. One from before may be gone,
 * which would leave open whether this arrived. `tls` is there because the environment could turn
 * these checks off.
 */
export function exactly(address: string, init: RequestInit) {
  const how = { ...init, redirect: "manual", keepalive: false, tls: { rejectUnauthorized: true } } as const
  return (address.startsWith("http:") ? direct : fetch)(address, how)
}

/**
 * Like `fetch` for a plain address on this computer, but never through a proxy. With `HTTP_PROXY`,
 * Bun's `fetch` would send the whole request there, readable and with its token.
 */
export function direct(address: string, { method = "GET", headers, body, signal }: RequestInit) {
  return new Promise<Response>((answered, failed) => {
    const options = { method, headers: Object.fromEntries(new Headers(headers)), agent: false as const }
    const asked = request(address, { ...options, ...(signal ? { signal } : {}) }, (answer) => {
      try {
        const { statusCode: status = 0, rawHeaders: raw } = answer
        const got = new Headers()
        for (let at = 0; at < raw.length; at += 2) got.append(raw[at]!, raw[at + 1]!)
        const empty = [204, 205, 304].includes(status)
        if (empty) answer.resume()
        answered(new Response(empty ? null : (Readable.toWeb(answer) as ReadableStream<Uint8Array>), { status, headers: got }))
      } catch (error) {
        // Nothing that `fetch` would accept either, such as a status of 999.
        asked.destroy()
        failed(error)
      }
    })
    asked.on("error", failed)
    asked.end(body)
  })
}
