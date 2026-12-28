// Waits on this computer for the browser to come back from OpenAI's page. The answer in its
// address only helps the agent daemon that made the link.

import { createServer } from "node:http"
import type { AddressInfo } from "node:net"

import { callback } from "./chatgpt.ts"

const LONGEST = 15 * 60_000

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
 * Listens on any free port, only for this computer. Returns nothing if that isn't possible. The
 * person can still copy the address from their browser then.
 */
export async function listen(longest = LONGEST): Promise<Listener | undefined> {
  let wanted: { state: string; found: (address: string) => void } | undefined
  const server = createServer((request, response) => {
    const { port } = server.address() as AddressInfo
    const at = callback(port)
    const url = URL.parse(request.url ?? "", at)
    // Another site can lead a browser here by another name, or guess.
    const fits =
      request.method === "GET" &&
      request.headers.host === `127.0.0.1:${port}` &&
      wanted &&
      url &&
      `${url.origin}${url.pathname}` === at &&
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
    server.listen(0, "127.0.0.1", () => resolve(true))
  })
  if (!started) return void close()
  server.unref()
  const { port } = server.address() as AddressInfo
  return { port, close, expect: (state) => new Promise((found) => (wanted = { state, found })) }
}
