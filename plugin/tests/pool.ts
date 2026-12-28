// Runs in the runtime of OpenCode, which keeps connections in its own way. Loses all of them, as a
// laptop does in another network, and then sends a file and its prompt.

import { randomUUID } from "node:crypto"
import { createServer } from "node:http"
import type { AddressInfo } from "node:net"

import { prompt, sendFile, sessions, VERSION } from "../src/server.ts"
import { Cable } from "./cable.ts"

const server = createServer((request, response) => {
  request.resume().on("end", () => {
    // Late enough that several requests at once need several connections.
    setTimeout(() => response.writeHead(200, { "swarm-device-version": String(VERSION) }).end("[]"), 200)
  })
})
await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
const cable = await Cable.to(`http://127.0.0.1:${(server.address() as AddressInfo).port}`)
const access = { server: cable.url, username: "alex", token: "t" }
await Promise.all([1, 2, 3, 4, 5].map(() => sessions(access)))
cable.change()
const file = { id: randomUUID(), name: "notes.txt", contents: new Uint8Array(15) }
await sendFile(access, file, AbortSignal.timeout(5_000))
console.log("the file arrived")
await prompt(access, "s", randomUUID(), "Read it", [file.id])
console.log("the prompt arrived")
process.exit()
