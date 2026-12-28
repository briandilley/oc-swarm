// Forwards a port over HTTPS in OpenCode's own runtime, for forward.test.ts.

import { createHash } from "node:crypto"
import { connect, type Socket } from "node:net"

import { connectTo } from "../src/certificate.ts"
import { Forwards } from "../src/forward.ts"
import { Link } from "../src/link.ts"

const [ours = "", other = "", fingerprint = ""] = process.argv.slice(2)
const swarm = { server: ours, fingerprint, username: "alex", token: "secret" }
const forwards = new Forwards({
  link: new Link(() => {}),
  load: async () => swarm,
  request: (account, ask) => ask(account),
  changed: () => {},
  tell: () => {},
})
const all = async (socket: Socket) => {
  const parts: Buffer[] = []
  for await (const part of socket) parts.push(part)
  return Buffer.concat(parts)
}
const visit = async (port: number) => {
  const { local } = await forwards.open("sandbox", port)
  return connect({ host: "127.0.0.1", port: local, allowHalfOpen: true })
}
const attempt = (server: string, fingerprint?: string) =>
  connectTo({ server, fingerprint }, AbortSignal.timeout(5_000)).then(
    (socket) => (socket.destroy(), "connected"),
    (error) => error.constructor.name as string,
  )

const large = Buffer.alloc(30_000_000, "0123456789")
const up = await visit(1)
const sum = all(up)
for (let at = 0; at < large.length; at += 1_000_000)
  if (!up.write(large.subarray(at, at + 1_000_000))) await new Promise((ready) => up.once("drain", ready))
up.end()
// Reads slowly at first, so that it has to wait here and there.
const down = await visit(2)
await new Promise((later) => setTimeout(later, 500))
console.log(JSON.stringify({
  up: `${await sum}` === createHash("sha256").update(large).digest("hex"),
  down: (await all(down)).equals(large),
  impostor: await attempt(other, fingerprint),
  // This computer trusts our certificate now, for one name.
  trusted: await attempt(ours),
  otherName: (await attempt(ours.replace("localhost", "127.0.0.1"))) !== "connected",
  unknown: (await attempt(other)) !== "connected",
}))
process.exit()
