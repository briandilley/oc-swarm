import assert from "node:assert/strict"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { test } from "node:test"

import { AttachedFiles } from "../src/attached.ts"

const folder = await mkdtemp(join(tmpdir(), "attached-"))
const file = async (name: string) => {
  await writeFile(join(folder, name), "x".repeat(10))
  return join(folder, name)
}
const prompt = (name: string) => ({
  text: "See this",
  files: [{ uri: `data:text/plain,${"x".repeat(10)}`, name }],
})

test("files that nobody sends make room for others, first those without a prompt", async () => {
  const files = new AttachedFiles(30)
  const { labels = "" } = (await files.drop("one", await file("a.log"), "")) ?? {}
  await files.take("two", "first", prompt("b.log"))
  await files.take("two", "second", prompt("c.log"))
  assert.equal(files.of("first")?.length, 1)
  await files.take("three", "third", prompt("d.log"))
  await assert.rejects(files.take("one", "late", { text: labels }), /isn't here any more/)
  assert.equal(files.of("first")?.length, 1)
  await files.take("three", "fourth", prompt("e.log"))
  assert.equal(files.of("first"), undefined)
  assert.deepEqual(
    ["second", "third", "fourth"].map((one) => files.of(one)?.length),
    [1, 1, 1],
  )
})

test("a file that was dropped counts once, also when its prompt has it", async () => {
  const files = new AttachedFiles(20)
  const { labels = "", paths } = (await files.drop("one", await file("a.log"), "")) ?? {}
  assert.deepEqual(
    paths?.map((path) => path.split(", which is ")[0]),
    [join(folder, "a.log")],
  )
  await files.take("one", "first", { text: labels })
  await files.take("two", "second", prompt("b.log"))
  assert.equal(files.of("first")?.length, 1)
})

test("nothing stays of a session that was deleted", async () => {
  const files = new AttachedFiles()
  const { labels = "" } = (await files.drop("one", await file("a.log"), "")) ?? {}
  await files.take("one", "first", prompt("b.log"))
  await files.take("two", "second", prompt("c.log"))
  files.leave("one")
  assert.equal(files.of("first"), undefined)
  assert.equal(files.of("second")?.length, 1)
  await assert.rejects(files.take("one", "again", { text: labels }), /isn't here any more/)
  await rm(folder, { recursive: true })
})
