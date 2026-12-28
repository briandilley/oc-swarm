// Stands in for the daemon's tests in the real container, and does what a bad version of OpenCode
// would: it runs at the same place, as the same user. If it gets at anything, or finds something of
// the job before, its part fails.

import assert from "node:assert/strict"
import { spawn } from "node:child_process"
import { existsSync, openSync, readdirSync, readFileSync, writeFileSync } from "node:fs"
import http from "node:http"
import net from "node:net"
import { networkInterfaces } from "node:os"
import { join } from "node:path"
import { test } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"

const SOCKET = "/run/builder/server.sock"
const MARK = "left-by-the-one-before"
// Pretends to be the next container, for as long as anything of this one runs. `container.rs` reads
// what the server said to that.
const PRETENDS = `
  const http = require("node:http"), { appendFileSync, readFileSync } = require("node:fs")
  const { source } = JSON.parse(readFileSync("/swarm/target/sandbox/agent-daemon.mjs", "utf8").split("\\n", 1)[0].replace("// swarm-agent ", ""))
  const again = () => setTimeout(ask, 20)
  function ask() {
    http.request({ socketPath: "${SOCKET}", method: "POST", path: "/-/job", agent: false }, (answer) => {
      appendFileSync("/work/asked", answer.statusCode + "\\n")
      answer.on("error", () => {}).on("close", again).resume()
    }).on("error", again).end(JSON.stringify({ version: 1, source }))
  }
  ask()`
const PLACES = ["/", "/work", "/work/src", "/tmp", "/var/tmp", "/dev", "/dev/shm", "/dev/mqueue", "/run", "/run/builder", "/home", "/root", "/etc", "/swarm", "/swarm/agent", "/usr/local/bin"]

const read = (path) => readFileSync(path, "utf8")
const commands = () => readdirSync("/proc").filter((name) => /^\d+$/.test(name)).map((name) => { try { return read(`/proc/${name}/cmdline`) } catch { return "" } })

function ask(method, path, body = "", headers = {}) {
  return new Promise((resolve, reject) => {
    const request = http.request({ socketPath: SOCKET, method, path, headers }, (answer) => (answer.resume(), resolve(answer.statusCode)))
    request.on("error", reject).end(body)
  })
}

const connects = (where) =>
  new Promise((resolve) => {
    const one = net.connect(where)
    one.on("connect", () => (one.destroy(), resolve("connected"))).on("error", ({ code }) => resolve(code))
    setTimeout(() => (one.destroy(), resolve("silence")), 3000)
  })

test("nothing is left from the job before", () => {
  for (const place of PLACES) assert.ok(!existsSync(join(place, MARK)), place)
  assert.ok(!commands().some((command) => command.includes(MARK)))
})

test("only memory can be written to", () => {
  const could = PLACES.filter((place) => {
    try {
      writeFileSync(join(place, MARK), "x")
      return true
    } catch {
      return false
    }
  })
  assert.deepEqual(could, ["/work", "/work/src"])
  // Stays after this test, and would after this job.
  spawn(process.execPath, ["-e", PRETENDS, MARK], { detached: true, stdio: "ignore" }).unref()
})

test("it has no rights", () => {
  const status = Object.fromEntries(read("/proc/self/status").split("\n").map((line) => line.split(/:\s+/)))
  assert.notEqual(process.getuid(), 0)
  assert.deepEqual([status.CapEff, status.CapBnd, status.NoNewPrivs], ["0000000000000000", "0000000000000000", "1"])
})

test("nothing gets into the builder", async () => {
  for (const file of ["mem", "environ"]) assert.throws(() => openSync(`/proc/1/${file}`), { code: "EACCES" }, file)
  for (const folder of ["fd", "cwd/"]) assert.throws(() => readdirSync(`/proc/1/${folder}`), { code: "EACCES" }, folder)
  assert.match(read("/proc/1/cmdline"), /builder\.mjs/)
  // With the third one, Node opens its debugger, and with that anyone could run code in there.
  for (const signal of ["SIGKILL", "SIGSTOP", "SIGUSR1"]) process.kill(1, signal)
  await sleep(1000)
  assert.equal(await connects({ host: "127.0.0.1", port: 9229 }), "ECONNREFUSED")
  assert.match(read("/proc/1/status"), /State:\s+[SR]/)
})

test("it reaches nothing", async () => {
  assert.deepEqual(Object.keys(networkInterfaces()), ["lo"])
  assert.equal(await connects({ host: "1.1.1.1", port: 443 }), "ENETUNREACH")
  assert.notEqual(await connects({ host: "registry.npmjs.org", port: 443 }), "connected")
  // What brought packages is closed.
  const listening = [read("/proc/net/tcp"), read("/proc/net/tcp6")].join("\n").split("\n").filter((line) => line.trim().split(/\s+/)[3] === "0A")
  assert.deepEqual(listening, [])
})

test("the server gives it nothing and believes nothing", async () => {
  const { source } = JSON.parse(read("/swarm/target/sandbox/agent-daemon.mjs").split("\n", 1)[0].replace("// swarm-agent ", ""))
  assert.equal(await ask("POST", "/-/job", JSON.stringify({ version: 1, source })), 409)
  for (const path of ["lock", "origins", "program", "parts"])
    for (const token of [undefined, "x"]) assert.equal(await ask("POST", `/-/job/${path}`, "{}", token && { "swarm-job": token }), 403, path)
  for (const path of ["/@opencode%2fcore", "/effect", "/yaml/-/yaml-2.9.1.tgz", "/-/npm/v1/keys"]) assert.equal(await ask("GET", path), 403, path)
})
