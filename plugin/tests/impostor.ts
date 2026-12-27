// Another server takes the address of ours while the plugin already knows our certificate.
// Runs in OpenCode's own runtime, for certificate.test.ts.

import { readFileSync } from "node:fs"
import { createServer } from "node:https"
import type { AddressInfo } from "node:net"
import { join } from "node:path"

import { fetchFrom, lookAt } from "../src/certificate.ts"

const folder = process.argv[2]!
const requests: string[] = []
const listen = async (name: string, port: number) => {
  const read = (file: string) => readFileSync(join(folder, file))
  const server = createServer({ key: read(`${name}-key`), cert: read(name) }, (request, response) => {
    requests.push(`${name} ${request.url}`)
    response.setHeader("connection", "close").end(name)
  })
  await new Promise<void>((ready) => server.listen(port, "127.0.0.1", ready))
  return server
}

const ours = await listen("ours", 0)
const { port } = ours.address() as AddressInfo
const server = `https://localhost:${port}`
const { fingerprint } = await lookAt(server)
const first = await (await fetchFrom({ server, fingerprint }, "/first", {})).text()
ours.closeAllConnections()
await new Promise((closed) => ours.close(closed))
await listen("other", port)
// Checks really are off for others.
await fetch(`${server}/plain`)
const then = await fetchFrom({ server, fingerprint }, "/secret", {}).then(
  () => "answered",
  (error) => error.constructor.name,
)
console.log(JSON.stringify({ first, then, requests }))
process.exit()
