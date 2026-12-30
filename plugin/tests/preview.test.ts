// What `/swarm-preview` says when the page of a session can't show its site.

import assert from "node:assert/strict"
import { createServer } from "node:http"
import type { AddressInfo } from "node:net"
import { test } from "node:test"

import { whyNoPreview } from "../src/preview.ts"
import { showsPreviews, VERSION } from "../src/server.ts"

test("it says what is missing, and nothing if the page can show the site", () => {
  const now = { endedBecause: null, state: "idle" } as const
  assert.equal(whyNoPreview(now, true), undefined)
  assert.match(whyNoPreview(now, undefined)![1], /too old.*\/swarm-ports/)
  assert.match(whyNoPreview(now, false)![1], /can't show previews yet.*\/swarm-ports/)
  assert.deepEqual(whyNoPreview({ ...now, endedBecause: "The sandbox was deleted." }, true), ["No preview", "The sandbox was deleted."])
  for (const state of ["cloning", "notCloned"] as const) assert.match(whyNoPreview({ ...now, state }, true)![1], /no repository yet/)
})

test("servers that don't say it are too old, and others that fail aren't", async () => {
  let status = 200
  let answer: object = {}
  const server = createServer((_, response) => {
    response.writeHead(status, { "swarm-device-version": String(VERSION), "content-type": "application/json" })
    response.end(JSON.stringify(answer))
  })
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  const access = { server: `http://127.0.0.1:${(server.address() as AddressInfo).port}`, token: "one" }
  try {
    for (const previews of [true, false, undefined]) {
      answer = { version: "development", previews }
      assert.equal(await showsPreviews(access), previews)
    }
    status = 404
    assert.equal(await showsPreviews(access), undefined)
    status = 500
    await assert.rejects(showsPreviews(access))
  } finally {
    server.closeAllConnections()
    server.close()
  }
})
