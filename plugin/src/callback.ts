// Waits on this computer for the browser to come back from a page where someone signs in. The
// answer in its address only helps whoever made the link.

import { createServer } from "node:http"
import type { AddressInfo } from "node:net"

import { LONGEST_SIGN_IN } from "./answer.ts"

const page = (title: string, text: string) => `<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width">
<title>${title}</title>
<body style="font-family: system-ui, sans-serif; max-width: 30rem; margin: 20vh auto; padding: 0 1rem">
<h1 style="font-size: 1.25rem">${title}</h1>
<p>${text}</p>
</html>
`
const DONE = page("Go back to OpenCode", "It finishes signing you in and says whether that worked. You can close this page.")
const WRONG = page("This isn't an answer to your sign-in", "Go back to OpenCode, and use the link that it shows now.")

export type Listener = {
  port: number
  /** Lets in only the answer with this in it, and only once. */
  expect: (state: string) => Promise<string>
  close: () => void
}

/**
 * Listens on this port, or any free one, only for this computer. Returns nothing if that isn't
 * possible. The person can still copy the address from their browser then. `callback` is the
 * address where the browser comes back to at a port.
 */
export async function listen(callback: (port: number) => string, wantedPort = 0, longest = LONGEST_SIGN_IN): Promise<Listener | undefined> {
  let wanted: { state: string; found: (address: string) => void } | undefined
  const server = createServer((request, response) => {
    const { port } = server.address() as AddressInfo
    const at = callback(port)
    const url = URL.parse(request.url ?? "", at)
    const { host, origin, pathname } = new URL(at)
    // Another site can lead a browser here by another name, or guess.
    const fits =
      request.method === "GET" &&
      request.headers.host === host &&
      wanted &&
      url &&
      url.origin === origin &&
      url.pathname === pathname &&
      url.searchParams.getAll("state").join() === wanted.state
    response.writeHead(fits ? 200 : 400, {
      "content-type": "text/html; charset=utf-8",
      "content-security-policy": "default-src 'none'; style-src 'unsafe-inline'",
      "cache-control": "no-store",
      "referrer-policy": "no-referrer",
      connection: "close",
    })
    if (!fits) return void response.end(WRONG)
    const { found } = wanted!
    wanted = undefined
    response.end(DONE, close)
    found(url.href)
  })
  const close = () => {
    clearTimeout(timer)
    wanted = undefined
    server.close()
    server.closeIdleConnections()
  }
  const timer = setTimeout(close, longest)
  timer.unref()
  const started = await new Promise<boolean>((resolve) => {
    server.once("error", () => resolve(false))
    server.listen(wantedPort, "127.0.0.1", () => resolve(true))
  })
  if (!started) return void close()
  server.unref()
  const { port } = server.address() as AddressInfo
  return { port, close, expect: (state) => new Promise((found) => (wanted = { state, found })) }
}
