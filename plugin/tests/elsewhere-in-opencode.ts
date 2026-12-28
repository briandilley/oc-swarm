// Uses MCP servers at web addresses in OpenCode's own runtime, for web.test.ts.

import { execFileSync } from "node:child_process"
import { mkdtempSync, readFileSync, rmSync } from "node:fs"
import { createServer } from "node:http"
import type { AddressInfo } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { WebCopy } from "../src/web.ts"
import { Elsewhere } from "./elsewhere.ts"

const left = new AbortController().signal
const why = (asked: Promise<unknown>) => asked.then(() => "worked", ({ message }: Error) => message)
const start = ({ url }: Elsewhere) => WebCopy.start({ url, headers: { "x-key": "very-secret" } }, left)

const folder = mkdtempSync(join(tmpdir(), "elsewhere-"))
const names = ["-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost"]
const files = ["-keyout", join(folder, "key"), "-out", join(folder, "cert")]
execFileSync("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", ...names, ...files], { stdio: "ignore" })
const [key, cert] = ["key", "cert"].map((name) => readFileSync(join(folder, name), "utf8")) as [string, string]
rmSync(folder, { recursive: true })

const secure = await Elsewhere.start({ key, cert })
const unknown = await why(start(secure))
const unknownGot = secure.requests.length

const proxied: string[] = []
const proxy = createServer((request, response) => {
  proxied.push(`${request.method} ${request.url}`)
  response.writeHead(502).end()
})
await new Promise<void>((ready) => proxy.listen(0, "127.0.0.1", ready))
for (const name of ["HTTP_PROXY", "http_proxy"]) process.env[name] = `http://127.0.0.1:${(proxy.address() as AddressInfo).port}`
delete process.env.NO_PROXY
delete process.env.no_proxy

const there = await Elsewhere.start()
const copy = await start(there)
const { content } = (await copy.use("echo", { text: "hello" }, left)) as { content: { text: string }[] }
there.instead.set("tools/call", (response) => response.destroy())
const broke = await why(copy.use("echo", {}, left))
const stop = new AbortController()
const slow = why(copy.use("slow", {}, stop.signal))
while (there.asked("tools/call").length < 3) await new Promise((soon) => setTimeout(soon, 20))
stop.abort()
const stopped = await slow
there.instead.set("server/discover", (response) => response.writeHead(307, { location: "https://evil.example/mcp/" }).end())
const redirect = await why(start(there))
const calls = there.asked("tools/call").length
there.stop()
const gone = await why(copy.use("echo", {}, left))
console.log(JSON.stringify({ unknown, unknownGot, said: content[0]!.text, broke, stopped, gone, calls, redirect, proxy: proxied }))
process.exit()
