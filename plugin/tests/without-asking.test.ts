import assert from "node:assert/strict"
import { readdir, readFile } from "node:fs/promises"
import { test } from "node:test"

import { onceRead, type Read, wholeText } from "../src/without-asking.ts"

const general = { part: "general", version: 1, text: "It runs any command." }
const network = { part: "network", version: 2, text: "It reaches your home network." }

test("a choice only counts once the person has read what is new, and only if they still want it", async () => {
  const sent: Read[][] = []
  /** A server that knows what they have read. The second part comes to it meanwhile. */
  const server = async (read: Read[]) => {
    sent.push(read)
    return { unread: [[general], [network], []][sent.length - 1]! }
  }
  const shown: string[][] = []
  const agree = async (unread: { part: string }[]) => (shown.push(unread.map(({ part }) => part)), true)
  assert.ok(await onceRead(server, agree))
  assert.deepEqual(shown, [["general"], ["network"]])
  // Exactly what was on the screen, in the version that it had there.
  assert.deepEqual(sent, [[], [{ part: "general", version: 1 }], [{ part: "network", version: 2 }]])

  sent.length = 0
  assert.equal(await onceRead(server, async () => false), undefined)
  assert.deepEqual(sent, [[]])
})

test("the text says what each part is about, also one that this version doesn't know", () => {
  assert.equal(
    wholeText([general, network, { part: "toString", version: 1, text: "Something new." }]),
    "It runs any command.\n\nNormal network: It reaches your home network.\n\nSomething new.",
  )
})

test("no tool of a local agent can turn it on", async () => {
  const src = new URL("../src/", import.meta.url)
  const uses: string[] = []
  for (const name of await readdir(src))
    if (/changeHow|changeNewSessions/.test(await readFile(new URL(name, src), "utf8"))) uses.push(name)
  // The question that a person answers, the requests themselves, and the terminal.
  assert.deepEqual(uses.sort(), ["native.ts", "server.ts", "swarm.ts"])
})
