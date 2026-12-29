// Stands in for the internet in ./check-install. The machines there have no other network. It answers as GitHub, as the
// registries of images, as ocswarm.com and as whatever else has a folder, under their real names and with HTTPS. So people's
// commands need no other address, and everything checks who answers as it always does.
//   node stand-ins.mjs <folder>
// The folder has all that it knows:
//   key.pem, cert.pem     its certificate, for all of these names
//   registry              the port of a real registry on this computer
//   newest                the versions that are out, one in each line, with the newest first
//   releases/<version>/   the files of that version
//   commits               lines like "0.9.0-beta.1 3f9a…", for the commit of each
//   npm/<version>/        its plugin for OpenCode: plugin.tgz, and package.json from in there
//   hosts/<name>/         the files of any other server, such as hosts/ocswarm.com/install.sh
//   trouble               lines like "oc-swarm-linux changed": answers for addresses with that in them go wrong
//   asked                 it writes each address that a machine asked for there
// It listens on sockets in that folder: `internet` for the machines, `ai` for a model server in their own network, `link` for the
// network between them, and `control`.
// The last one gives a machine what it should run: ./check-install puts that there, and gets what it said.
import { appendFileSync, existsSync, readFileSync, statSync } from "node:fs"
import http from "node:http"
import https from "node:https"
import net from "node:net"
import { join, normalize } from "node:path"
import { ai } from "./ai.mjs"
import { api, page, spoil } from "./github.mjs"
import { npm } from "./npm.mjs"

const folder = process.argv[2]
const at = (...names) => join(folder, ...names)
const read = (...names) => (existsSync(at(...names)) && statSync(at(...names)).isFile() ? readFileSync(at(...names)) : undefined)
const lines = (name) => (read(name) ?? "").toString().split("\n").filter(Boolean)
const FILES = "release-assets.githubusercontent.com"

/** What a server has at an address. */
function find(host, url) {
  if (host === "github.com") {
    const versions = lines("newest")
    const file = (version, name) => (versions.includes(version) && read("releases", version, name) ? { moved: `https://${FILES}/${version}/${name}` } : undefined)
    const found = page(url, "/briandilley/oc-swarm", { tags: versions, versions, file })
    if (found !== undefined) return found
  }
  if (host === "api.github.com") {
    const commits = new Map(lines("commits").map((line) => line.split(" ")))
    const message = (name) => `OpenCode Swarm ${name}\n\n${read("releases", name, "oc-swarm-downloads.txt")}`
    const versions = lines("newest").map((name) => ({ name, commit: commits.get(name), message: message(name) }))
    return api(url, "/briandilley/oc-swarm", versions)
  }
  if (host === "registry.npmjs.org") {
    // Older versions had no plugin there.
    const versions = lines("newest").filter((version) => existsSync(at("npm", version)))
    const found = npm(url, versions, (version, name) => read("npm", version, name))
    if (found !== undefined) return found
  }
  const path = normalize(decodeURIComponent(url.split("?")[0]))
  return host === FILES ? read("releases", path) : read("hosts", host, path)
}

/** The registries are real, so that Docker talks to it as always. */
function fromRegistry(request, answer, how) {
  const options = { port: Number(read("registry")), method: request.method, path: request.url, headers: request.headers }
  const asked = http.request(options, (came) => {
    if (!how) {
      answer.writeHead(came.statusCode, came.headers)
      return came.pipe(answer)
    }
    const parts = []
    came.on("data", (part) => parts.push(part))
    came.on("end", () => spoil(how, Buffer.concat(parts), answer) || answer.end())
  })
  asked.on("error", () => answer.writeHead(502).end())
  request.pipe(asked)
}

const internet = https.createServer({ key: read("key.pem"), cert: read("cert.pem") }, (request, answer) => {
  const host = (request.headers.host ?? "").replace(/:\d+$/, "")
  const address = `${host}${request.url}`
  appendFileSync(at("asked"), `${request.method} ${address}\n`)
  const trouble = lines("trouble").map((line) => line.split(" ")).find(([part]) => address.includes(part))
  if (["ghcr.io", "registry-1.docker.io"].includes(host)) return fromRegistry(request, answer, trouble?.[1])
  const found = find(host, request.url)
  if (found === undefined) return answer.writeHead(404).end("Not Found")
  if (found.moved) return answer.writeHead(302, { location: found.moved }).end()
  if (!spoil(trouble?.[1], Buffer.from(found), answer)) answer.end(found)
})

// A cable from each machine to all others. QEMU puts the length before each piece.
const cables = new Set()
const link = net.createServer((cable) => {
  let rest = Buffer.alloc(0)
  cables.add(cable)
  cable.on("error", () => {})
  cable.on("close", () => cables.delete(cable))
  cable.on("data", (data) => {
    rest = Buffer.concat([rest, data])
    while (rest.length >= 4 && rest.length >= 4 + rest.readUInt32BE()) {
      const piece = rest.subarray(0, 4 + rest.readUInt32BE())
      rest = rest.subarray(piece.length)
      for (const other of cables) if (other !== cable) other.write(piece)
    }
  })
})

/** For each machine: what waits to be run, who waits for something to run, and who waits for an answer. */
const machines = new Map()
let number = 0
const control = http.createServer(async (request, answer) => {
  const [, what, name, id] = request.url.split("/")
  if (!machines.has(name)) machines.set(name, { waiting: [], ready: undefined, runs: new Map() })
  const machine = machines.get(name)
  const parts = []
  for await (const part of request) parts.push(part)
  const body = Buffer.concat(parts)
  if (what === "run") {
    number++
    machine.runs.set(String(number), answer)
    machine.waiting.push({ id: number, body })
  } else if (what === "next") {
    // A machine that started again has given up on what it asked before.
    machine.ready = answer
  } else if (what === "done") {
    const [run, code] = id.split("-")
    machine.runs.get(run)?.writeHead(200, { "x-code": code }).end(body)
    machine.runs.delete(run)
    answer.end()
  }
  if (machine.ready && !machine.ready.destroyed && machine.waiting.length) {
    const { id, body } = machine.waiting.shift()
    machine.ready.writeHead(200, { "x-id": id }).end(body)
    machine.ready = undefined
  }
})
// Some of it takes many minutes, and nobody should give up meanwhile.
for (const server of [control, internet]) server.requestTimeout = 0

internet.listen(at("internet"))
http.createServer(ai).listen(at("ai"))
link.listen(at("link"))
control.listen(at("control"), () => console.log("ready"))
