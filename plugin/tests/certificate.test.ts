import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { mkdtemp, readFile, rm } from "node:fs/promises"
import { createServer } from "node:https"
import type { AddressInfo } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, before, test } from "node:test"
import { getCACertificates, setDefaultCACertificates } from "node:tls"

import { lookAt } from "../src/certificate.ts"
import { sessions } from "../src/server.ts"

const folder = await mkdtemp(join(tmpdir(), "certificate-"))
before(() => {
  for (const name of ["ours", "other"]) {
    const files = ["-keyout", join(folder, `${name}-key`), "-out", join(folder, name)]
    const names = ["-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost"]
    execFileSync("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", ...names, ...files], { stdio: "ignore" })
  }
})
after(() => rm(folder, { recursive: true, force: true }))

test("where requests can't check the fingerprint, nothing is sent, even to a trusted server", async () => {
  const [key, cert] = [await readFile(join(folder, "ours-key")), await readFile(join(folder, "ours"), "utf8")]
  const requests: string[] = []
  const server = createServer({ key, cert }, (request, response) => {
    requests.push(`${request.url}`)
    response.end("[]")
  })
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  const address = `https://localhost:${(server.address() as AddressInfo).port}`
  const usual = getCACertificates("default")
  const swarm = { username: "alex", token: "secret" }
  const refuses = { message: /this version of OpenCode can't check that safely\. Nothing was sent to it/ }
  try {
    // This test runs in Node. It doesn't offer to compare a fingerprint that it can't check.
    await assert.rejects(sessions({ ...swarm, server: address }), refuses)
    // Node's fetch would let this one through.
    setDefaultCACertificates([...usual, cert])
    await fetch(`${address}/plain`)
    const { fingerprint } = await lookAt(address)
    await assert.rejects(sessions({ ...swarm, server: address, fingerprint }), refuses)
    assert.deepEqual(requests, ["/plain"])
  } finally {
    setDefaultCACertificates(usual)
    server.closeAllConnections()
    server.close()
  }
})

test("OpenCode checks the fingerprint even if checks are turned off for everything else", () => {
  const opencode = join(import.meta.dirname, "../node_modules/.bin/opencode")
  const env = { ...process.env, BUN_BE_BUN: "1", NODE_TLS_REJECT_UNAUTHORIZED: "0" }
  // The runtime inside the real OpenCode runs this instead of OpenCode.
  const output = execFileSync(opencode, [join(import.meta.dirname, "impostor.ts"), folder], { env, encoding: "utf8" })
  assert.deepEqual(JSON.parse(output), { first: "ours", then: "Impostor", requests: ["ours /first", "other /plain"] })
})

// macOS only has 127.0.0.1, unless someone adds the others.
test("a proxy never gets a request for this computer", { skip: process.platform === "darwin" }, () => {
  const opencode = join(import.meta.dirname, "../node_modules/.bin/opencode")
  const env = { ...process.env, BUN_BE_BUN: "1" }
  const output = execFileSync(opencode, [join(import.meta.dirname, "proxied.ts")], { env, encoding: "utf8", timeout: 30_000 })
  assert.deepEqual(JSON.parse(output), {
    text: "first\nlast\n",
    nothing: 204,
    strange: "failed",
    first: "first\n",
    rest: "failed",
    secure: "failed",
    server: ["POST /api Bearer secret {}", "GET /nothing Bearer secret ", "GET /strange Bearer secret ", "GET /endless Bearer secret "],
    proxy: ["CONNECT swarm.example:443"],
  })
})
