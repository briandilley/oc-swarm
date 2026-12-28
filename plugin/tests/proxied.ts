// Asks servers while a proxy is set, and tells what each side got.
// Runs in OpenCode's own runtime, for certificate.test.ts.

import { createServer } from "node:http"
import type { AddressInfo } from "node:net"

import { fetchFrom } from "../src/certificate.ts"

const got = { server: [] as string[], proxy: [] as string[] }
const swarm = createServer(async (request, response) => {
  let body = ""
  for await (const part of request) body += part
  got.server.push(`${request.method} ${request.url} ${request.headers.authorization} ${body}`)
  if (request.url === "/strange") return void response.writeHead(999).end()
  if (request.url === "/nothing") return void response.writeHead(204).end()
  response.write("first\n")
  // The rest never comes.
  if (request.url !== "/endless") response.end("last\n")
})
const proxy = createServer((request, response) => {
  got.proxy.push(`${request.method} ${request.url} ${request.headers.authorization}`)
  response.writeHead(502).end()
})
proxy.on("connect", ({ url }, socket) => {
  got.proxy.push(`CONNECT ${url}`)
  socket.on("error", () => {}).end("HTTP/1.1 502 No\r\n\r\n")
})
const listen = async (server: typeof swarm, host: string) => {
  await new Promise<void>((ready) => server.listen(0, host, ready))
  return `http://${host}:${(server.address() as AddressInfo).port}`
}
const server = await listen(swarm, "127.0.0.2")
const address = await listen(proxy, "127.0.0.1")
for (const name of ["HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy"]) process.env[name] = address
// OpenCode sets these when it starts.
process.env.NO_PROXY = process.env.no_proxy = "127.0.0.1,localhost,::1"

const headers = { authorization: "Bearer secret" }
const answer = await fetchFrom({ server }, "/api", { method: "POST", headers, body: "{}" })
const text = await answer.text()
const nothing = (await fetchFrom({ server }, "/nothing", { headers })).status
const fails = (asked: Promise<unknown>) => asked.then(() => "answered", () => "failed")
const strange = await fails(fetchFrom({ server }, "/strange", { headers }))
const stop = new AbortController()
const endless = (await fetchFrom({ server }, "/endless", { headers, signal: stop.signal })).body!.getReader()
const first = new TextDecoder().decode((await endless.read()).value)
stop.abort()
const rest = await fails(endless.read())
// Encrypted requests still go through the proxy, which only learns the name.
const secure = await fails(fetchFrom({ server: "https://swarm.example" }, "/api", { headers }))
console.log(JSON.stringify({ text, nothing, strange, first, rest, secure, ...got }))
process.exit()
