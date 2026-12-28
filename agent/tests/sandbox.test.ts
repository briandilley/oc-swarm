// Runs commands through the driver that OpenCode gets. A server in here stands in for the
// worker and the helper, and decides what arrives and when.

import { Effect, Stream } from "effect"
import { ChildProcess } from "effect/process"
import { build } from "esbuild"
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import net, { type AddressInfo, type Socket } from "node:net"
import { after, before, test } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"
import { fileURLToPath } from "node:url"
import protobuf from "protobufjs"

const here = (path: string) => fileURLToPath(new URL(path, import.meta.url))

const proto = (name: string) => readFileSync(here(`../../crates/protocol/proto/swarm/v1/${name}.proto`), "utf8")
const { root } = protobuf.parse(proto("sandbox"))
protobuf.parse(proto("terminal"), root)
protobuf.parse(proto("ports"), root)
const HelperReply = root.lookupType("swarm.v1.HelperReply")

type Reply = { stdout: Uint8Array } | { stderr: Uint8Array } | { exit: number }
/** What the next command prints. Without an exit code, its connection is lost after that. */
let replies: Reply[] = []

const worker = net.createServer(async (socket: Socket) => {
  socket.on("error", () => {})
  const asked = socket[Symbol.asyncIterator]()
  await asked.next()
  socket.write("HTTP/1.1 200 Connection established\r\n\r\n")
  await asked.next()
  for (const reply of replies) {
    const body = HelperReply.encode(HelperReply.create(reply)).finish()
    const size = Buffer.alloc(4)
    size.writeUInt32BE(body.length)
    socket.write(Buffer.concat([size, body]))
  }
  socket.end()
})

const { sandboxes } = await load()
/** Node can't read the daemon's files as they are, because they include those of the protocol. */
async function load(): Promise<typeof import("../src/sandbox")> {
  // In here, because it needs the packages.
  const outfile = here("../node_modules/.cache/sandbox-test.mjs")
  await build({
    entryPoints: [here("../src/sandbox.ts")],
    outfile,
    bundle: true,
    platform: "node",
    format: "esm",
    packages: "external",
    loader: { ".proto": "text" },
  })
  return import(outfile)
}

before(async () => {
  await new Promise<void>((resolve) => worker.listen(0, "127.0.0.1", resolve))
  process.env.http_proxy = `http://127.0.0.1:${(worker.address() as AddressInfo).port}`
})
after(() => worker.close())

const connect = () => {
  const binding = { sandbox: "one" }
  const input = { workspaceID: "one", binding, saveBinding: () => Effect.void }
  return sandboxes.connect(input as never) as Effect.Effect<import("@opencode/sdk/effect").EnvironmentDriver.Driver>
}
const start = Effect.flatMap(connect(), ({ spawner }) => spawner.spawn(ChildProcess.make("print", [])))
const collect = <E>(output: Stream.Stream<Uint8Array, E>) => Effect.map(Stream.runCollect(output), (all) => Buffer.concat(all))
const run = <T, E>(work: Effect.Effect<T, E, import("effect").Scope.Scope>) => Effect.runPromise(Effect.scoped(work))

const PART = 32 * 1024
const MB = 1024 * 1024
/** Numbered, so that a missing or moved part shows. */
const part = (number: number) => Buffer.alloc(PART, `${number} `)

test("everything arrives in order, however much there is before OpenCode asks for it", async () => {
  for (const size of [PART, MB, 2 * MB, 6 * MB]) {
    const parts = Array.from({ length: size / PART }, (_, number) => part(number))
    replies = [...parts.map((stdout, number) => (number % 5 ? { stdout } : { stderr: stdout })), { exit: 3 }]
    const [all, code] = await run(
      Effect.gen(function* () {
        const running = yield* start
        // Enough for the daemon to take as much as it wants to.
        yield* Effect.promise(() => sleep(200))
        return [yield* collect(running.all), yield* running.exitCode] as const
      }),
    )
    assert.equal(all.length, size)
    assert.ok(all.equals(Buffer.concat(parts)), "something moved")
    assert.equal(code, 3)
  }
})

test("normal output and errors also arrive apart", async () => {
  replies = [{ stdout: part(1) }, { stderr: part(2) }, { stdout: part(3) }, { exit: 0 }]
  const [stdout, stderr] = await run(
    Effect.flatMap(start, (running) =>
      Effect.all([collect(running.stdout), collect(running.stderr)], { concurrency: "unbounded" }),
    ),
  )
  assert.ok(stdout.equals(Buffer.concat([part(1), part(3)])))
  assert.ok(stderr.equals(part(2)))
})

test("output that went to one reader is never missing for another without an error", async () => {
  replies = [{ stdout: part(1) }, { stderr: part(2) }, { exit: 0 }]
  const both = Effect.flatMap(start, (running) => Effect.andThen(collect(running.stdout), collect(running.all)))
  await assert.rejects(run(both), /already read/)
})

test("output that stops with the connection fails", async () => {
  replies = [{ stdout: part(1) }]
  await assert.rejects(run(Effect.flatMap(start, (running) => collect(running.stdout))), /connection to the sandbox was lost/)
})

test("OpenCode can stop reading, and the command still ends", async () => {
  replies = [...Array.from({ length: 96 }, (_, number) => ({ stdout: part(number) })), { exit: 0 }]
  const code = await run(
    Effect.flatMap(start, (running) =>
      Effect.andThen(Stream.runDrain(Stream.take(running.stdout, 1)), running.exitCode),
    ),
  )
  assert.equal(code, 0)
})

test("a file that arrives shortened is an error", async () => {
  const read = (size: number, contents: string, path: string, range?: { offset: number; length: number }) => {
    replies = [{ stdout: Buffer.from(`regular file\t${size}\t0\n${contents}`) }, { exit: 0 }]
    return run(
      Effect.flatMap(connect(), (driver) => {
        assert.ok(driver.overrides?.read)
        return Effect.map(driver.overrides.read(path, range), ({ bytes }) => Buffer.from(bytes).toString())
      }),
    )
  }
  await assert.rejects(read(5, "", "/workspace/a"), /Environment.Failed|shorter/)
  await assert.rejects(read(5, "1234", "/workspace/a"))
  await assert.rejects(read(5, "2", "/workspace/a", { offset: 1, length: 2 }))

  assert.equal(await read(5, "12345", "/workspace/a"), "12345")
  assert.equal(await read(5, "23", "/workspace/a", { offset: 1, length: 2 }), "23")
  assert.equal(await read(5, "5", "/workspace/a", { offset: 4, length: 9 }), "5")
  assert.equal(await read(5, "", "/workspace/a", { offset: 7, length: 9 }), "")
  // Someone may be adding to it, and Linux makes up the size of its own files.
  assert.equal(await read(5, "1234567", "/workspace/a"), "1234567")
  assert.equal(await read(0, "text", "/proc/version"), "text")
  assert.equal(await read(4096, "up", "/sys/class/net/eth0/operstate"), "up")
})
