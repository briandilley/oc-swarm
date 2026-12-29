// Runs OpenCode's own scripts for files on this computer. On a Mac, they need what `mac.ts` adds.

import { execDefaults } from "@opencode/core/environment/exec-defaults"
import { Effect, Stream } from "effect"
import { type ChildProcess, ChildProcessSpawner } from "effect/process"
import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, utimesSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, test } from "node:test"

import { alsoOnMac } from "../src/mac.ts"

const top = mkdtempSync(join(tmpdir(), "files-"))
after(() => rmSync(top, { recursive: true }))
const at = (name: string) => join(top, name)

const spawner = ChildProcessSpawner.make((command: ChildProcess.Command) =>
  Effect.sync(() => {
    assert.ok(command._tag === "StandardCommand")
    const [program = "", ...words] = alsoOnMac([command.command, ...command.args.map(String)])
    const { stdout, stderr, status } = spawnSync(program, words, { env: { ...process.env, LC_ALL: "C" } })
    return ChildProcessSpawner.makeHandle({
      pid: ChildProcessSpawner.ProcessId(1),
      exitCode: Effect.succeed(ChildProcessSpawner.ExitCode(status ?? 137)),
      stdout: Stream.make(stdout),
      stderr: Stream.make(stderr),
    } as never)
  }),
)
const files = execDefaults(spawner)
const run = <T, E>(work: Effect.Effect<T, E>) => Effect.runPromise(work)
const fails = (work: Effect.Effect<unknown, unknown>) => run(Effect.flip(work)) as Promise<{ _tag: string; actual?: string }>

const NAME = "a note\nwith 'two' lines.txt"
writeFileSync(at(NAME), "Milk and bread")
utimesSync(at(NAME), 1_700_000_000, 1_700_000_000)
writeFileSync(at("empty"), "")
mkdirSync(at("folder"))
symlinkSync(at(NAME), at("link"))
symlinkSync(at("nowhere"), at("broken"))

test("files are read whole or in part", async () => {
  const { info, bytes } = await run(files.read(at(NAME)))
  assert.deepEqual(info, { type: "file", size: 14, mtimeMs: 1_700_000_000_000 })
  assert.equal(Buffer.from(bytes).toString(), "Milk and bread")
  const part = async (offset: number, length: number) => Buffer.from((await run(files.read(at("link"), { offset, length }))).bytes).toString()
  assert.deepEqual([await part(0, 4), await part(5, 3), await part(9, 100), await part(50, 4), await part(3, 0)], ["Milk", "and", "bread", "", ""])
  assert.equal((await run(files.read(at("empty")))).bytes.length, 0)
})

test("what isn't a file, or isn't there, can be told apart", async () => {
  const wrong = await fails(files.read(at("folder")))
  assert.match(wrong._tag, /WrongKind/)
  assert.equal(wrong.actual, "directory")
  for (const name of ["nothing", "broken", "empty/below"]) assert.match((await fails(files.read(at(name))))._tag, /NotFound/, name)
})

test("links are seen as links, and folders list everything", async () => {
  const kinds = async (name: string) => (await run(files.stat(at(name)))).type
  assert.deepEqual([await kinds("link"), await kinds("broken"), await kinds("folder"), await kinds("empty")], ["symlink", "symlink", "directory", "file"])
  const listed = await run(files.list(top))
  assert.deepEqual(
    listed.map(({ name, type }) => `${type} ${name}`).sort(),
    ["directory folder", `file ${NAME}`, "file empty", "symlink broken", "symlink link"],
  )
  assert.deepEqual(await run(files.list(at("folder"))), [])
  assert.match((await fails(files.list(at("empty"))))._tag, /WrongKind/)
})

test("files move, and other commands stay as they are", async () => {
  await run(files.move(at("empty"), at("folder/moved")))
  assert.equal((await run(files.stat(at("folder/moved")))).size, 0)
  const other = ["sh", "-c", "stat -c %s note.txt"]
  assert.equal(alsoOnMac(other), other)
})
