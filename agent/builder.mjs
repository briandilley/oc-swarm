// The program of the container beside the server that builds the agent daemon with another version of
// OpenCode and tries it, with the parts of `try.mjs`. ADR 0062 says why, and what it may do.
//
// The container has no network. All that leads anywhere is a socket of the server, and this only
// asks there: for a version, for packages, and to hand in what came out. After one version it ends,
// and Docker starts it again with empty memory. So nothing of one version is left for the next.
//
// What it tries runs as the same user. So nothing may reach into this process: the container starts
// it without the signal that opens Node's debugger, and with a Node that nobody can read, which has
// Linux keep others of the same user out.

import { existsSync, mkdirSync, readFileSync, realpathSync, rmSync } from "node:fs"
import http from "node:http"
import net from "node:net"
import { join } from "node:path"
import { setTimeout as sleep } from "node:timers/promises"
import { fileURLToPath, pathToFileURL } from "node:url"
import { gzipSync } from "node:zlib"

import { labelOf } from "./label.mjs"
import { originOf } from "./origin.mjs"
import { fullHeaps, npm, PARTS, prepare, tryParts } from "./try.mjs"

/** As in `crates/server/src/builder.rs`. Both change together. */
const VERSION = 1
const SOCKET = process.env.SWARM_BUILDER ?? "/run/builder/server.sock"
/** The only place that can be written to. It is in memory. */
const WORK = "/work"
const TRIES = 3

const here = (path) => fileURLToPath(new URL(path, import.meta.url))
/** The program of this version of the swarm, which was tested. */
const TESTED = here("../target/sandbox/agent-daemon.mjs")

/** Waits for a version to try, for as long as it takes. If the server isn't there, it asks again. */
async function nextJob() {
  const hello = JSON.stringify({ version: VERSION, source: labelOf(TESTED).source })
  for (let refused; ; await sleep(1000)) {
    const job = await new Promise((resolve) => {
      const request = http.request({ socketPath: SOCKET, path: "/-/job", method: "POST" }, (answer) => {
        if (answer.statusCode !== 200) {
          if (refused !== answer.statusCode) console.error(`The server refuses this builder with ${(refused = answer.statusCode)}.`)
          answer.resume()
          return resolve()
        }
        let [text, begun] = ["", false]
        answer.setEncoding("utf8").on("data", (more) => {
          const lines = (text += more).split("\n")
          // The second one says that the job is over. The server takes no other container until this
          // connection is gone, and only the end of this process ends it.
          if (lines.length > 2) process.exit(0)
          if (!begun && lines.length > 1) resolve(JSON.parse(lines[0])), (begun = true)
        })
        // The server is gone. Nobody would hear of anything that comes after that.
        answer.on("error", () => {}).on("close", () => (begun ? process.exit(0) : resolve()))
      })
      request.on("error", () => resolve()).end(hello)
    })
    if (job) return job
  }
}

/** Says something about the job, or asks for something. */
function say(job, path, body) {
  return new Promise((resolve, reject) => {
    const headers = { "swarm-job": job.token, "content-length": Buffer.byteLength(body) }
    const request = http.request({ socketPath: SOCKET, path, method: "POST", headers }, async (answer) => {
      const parts = []
      try {
        for await (const part of answer) parts.push(part)
      } catch (error) {
        return reject(error)
      }
      resolve({ status: answer.statusCode, works: answer.statusCode < 300, text: Buffer.concat(parts).toString("utf8") })
    })
    request.on("error", reject).end(body)
  })
}

/** npm only speaks to an address with a port. */
async function openToNpm() {
  const all = net.createServer((from) => {
    const to = net.connect(SOCKET)
    for (const [one, other] of [[from, to], [to, from]]) one.on("error", () => other.destroy()).on("close", () => other.destroy()).pipe(other)
  })
  await new Promise((resolve) => all.listen(0, "127.0.0.1", resolve))
  process.env.npm_config_registry = `http://127.0.0.1:${all.address().port}/`
  return all
}

/** Everything that this version needs, after the server has checked what npm chose. */
async function getPackages(job, folder) {
  if (!(await prepare(job.openCode, folder))) return false
  const agent = join(folder, "agent")
  const lock = readFileSync(join(agent, "package-lock.json"))
  let approved
  for (let tries = 0; tries < TRIES; tries++) {
    if (tries) await sleep(5000)
    approved = await say(job, "/-/job/lock", lock)
    // The registry didn't answer the server.
    if (approved.status !== 503) break
  }
  if (!approved.works) return false
  const origins = JSON.parse(approved.text).map(({ statements, ...one }) => {
    try {
      return { name: one.name, number: one.number, from: originOf(one, statements) }
    } catch (error) {
      console.error(error)
      return { name: one.name, number: one.number, from: null }
    }
  })
  if (!(await say(job, "/-/job/origins", JSON.stringify(origins))).works) return false
  // npm compares each package with its checksum in the lock file.
  if (!(await npm(["ci"], agent)).works) return false
  rmSync(process.env.npm_config_cache, { recursive: true, force: true })
  return getClaude(agent)
}

/** Anthropic's package, for the tests. Its license doesn't let us pass it on, so the image comes without it. */
async function getClaude(agent) {
  const { getPackage } = await import(pathToFileURL(join(agent, "tests/anthropic.mjs")))
  for (let tries = 1; ; tries++) {
    try {
      return Boolean(await getPackage(process.env.npm_config_registry))
    } catch (error) {
      console.error(error)
      if (tries === TRIES) return false
      await sleep(5000)
    }
  }
}

/** How often something here ended for lack of memory: Linux did that, also for the whole computer, or Node by itself. */
function memoryRanOut() {
  const events = "/sys/fs/cgroup/memory.events"
  const byLinux = existsSync(events) ? /^oom_kill (\d+)$/m.exec(readFileSync(events, "utf8"))?.[1] : 0
  return Number(byLinux ?? 0) + fullHeaps
}

async function build(job) {
  console.log(`OpenCode ${job.openCode}`)
  const [folder, home, tmp] = ["src", "home", "tmp"].map((name) => join(WORK, name))
  for (const one of [folder, home, tmp]) mkdirSync(one, { recursive: true })
  Object.assign(process.env, { HOME: home, TMPDIR: tmp, npm_config_cache: join(WORK, "npm"), npm_config_update_notifier: "false" })
  const toNpm = await openToNpm()
  let ranOut = 0
  const tells = async (part, state) => {
    if (state === "running") ranOut = memoryRanOut()
    // That says nothing about this version. If this only ends, the server takes it like that.
    if (state === "failed" && memoryRanOut() > ranOut) throw new Error(`there wasn't enough memory to ${PARTS[part]}`)
    if (part === "fits" && state === "passed") {
      // Before anything of this version runs, so that it can't change what hosts get.
      toNpm.close()
      const program = gzipSync(readFileSync(join(folder, "target/sandbox/agent-daemon.mjs")), { level: 9 })
      const { status, works } = await say(job, "/-/job/program", program)
      if (!works) throw new Error(`the server refuses the program with ${status}`)
    }
    const { status, works } = await say(job, "/-/job/parts", JSON.stringify({ part, state }))
    if (!works) throw new Error(`the server refuses "${part} ${state}" with ${status}`)
  }
  const failed = await tryParts(folder, TESTED, Object.keys(PARTS), { packages: () => getPackages(job, folder), tells })
  console.log(failed.length ? `failed: ${failed.map((part) => PARTS[part]).join(", ")}` : "works")
}

if (process.argv[1] && realpathSync(process.argv[1]) === fileURLToPath(import.meta.url)) {
  // The first process of a container only gets signals that it asks for.
  for (const signal of ["SIGTERM", "SIGINT"]) process.on(signal, () => process.exit(0))
  if (process.argv[2] === "check") {
    // While the image is built, so that one that lacks something never gets to anyone.
    console.log(`builds for the source ${labelOf(TESTED).source}`)
  } else {
    await build(await nextJob())
    process.exit(0)
  }
}
