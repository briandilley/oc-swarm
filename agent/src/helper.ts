// Asks the helper in one of this person's sandboxes to do something. The worker
// passes this on, after checking whose sandbox it is.

import net from "node:net"

import protobuf from "protobufjs"

import definitions from "../../crates/protocol/proto/swarm/v1/sandbox.proto"
import ports from "../../crates/protocol/proto/swarm/v1/ports.proto"
import terminals from "../../crates/protocol/proto/swarm/v1/terminal.proto"
import type { Place } from "./ids"
import { toWorker } from "./worker"

const { root } = protobuf.parse(definitions)
// The daemon doesn't use these, but messages of the first file name them.
protobuf.parse(terminals, root)
protobuf.parse(ports, root)
const HelperRequest = root.lookupType("swarm.v1.HelperRequest")
const HelperReply = root.lookupType("swarm.v1.HelperReply")
const FilePart = root.lookupType("swarm.v1.FilePart")
const MOST_FILES = 100_000
/** Of a list of files, in bytes, besides contents that were asked for. */
const LARGEST_LIST = 64 * 1024 * 1024
/** For anything but commands, in milliseconds. */
const LONGEST_SILENCE = 30_000
const LINK = root.lookupEnum("swarm.v1.Entry.Kind").values.KIND_LINK

const LARGEST_MESSAGE = 1024 * 1024
const LONGEST_HEAD = 16 * 1024
const PART = 256 * 1024

export type Run = {
  command: readonly string[]
  folder: string
  environment: Record<string, string>
  /** Whether `send` follows. */
  input: boolean
  /** To end it later, along with everything it leaves running. */
  group: string
  /** Whether it also finds programs in the home folder, which anything in there could have put there. */
  findsOwnPrograms?: boolean
}

export type Reply = { stdout?: Uint8Array; stderr?: Uint8Array; exit?: number; problem?: string }
type AnyReply = Reply & {
  resolved?: Resolved
  folders?: Folders
  contents?: Uint8Array; file?: FileReply; done?: object }
/** Where a path really leads. */
export type Resolved = { path: string; folder: boolean }
/** Where things are in a sandbox. `programs` has what the worker brings. */
export type Folders = { workspace: string; home: string; programs: string }
type FileReply = { path: string; kind: number; bytes: number | bigint; version: Uint8Array; contents?: Uint8Array }

export type File = {
  /** From the folder that was listed. */
  path: string
  link: boolean
  bytes: number
  /** Differs once the file does. Empty if `.gitignore` leaves the file out. */
  version: string
  /** For a link, where it points. */
  contents: Buffer | undefined
}

/** What the helper itself can't or won't do, in words for the sandbox's owner. */
export class Refused extends Error {}

/** Closing it stops the command. */
export type Running = {
  replies: AsyncGenerator<Reply>
  /** The last part ends the input. */
  send: (contents: Uint8Array, last: boolean) => Promise<void>
  close: () => void
}

/** Sends a request, and returns what is needed to go on with it. */
async function ask(sandbox: string, request: object, signal?: AbortSignal) {
  const { socket, bytes } = await connect(sandbox, signal)
  const write = (type: protobuf.Type, message: object) => {
    const body = type.encode(type.create(message)).finish()
    const frame = Buffer.alloc(4 + body.length)
    frame.writeUInt32BE(body.length)
    frame.set(body, 4)
    return new Promise<void>((resolve, reject) =>
      socket.write(frame, (error) => (error ? reject(error) : resolve())),
    )
  }
  await write(HelperRequest, request)
  return { socket, write, replies: replies(bytes) }
}

export async function run(sandbox: string, run: Run): Promise<Running> {
  const { socket, write, replies } = await ask(sandbox, { run })
  return {
    replies,
    send: async (contents, last) => {
      for (let start = 0; start + PART < contents.length; start += PART) {
        await write(FilePart, { contents: contents.subarray(start, start + PART), last: false })
      }
      const rest = contents.length ? contents.length % PART || PART : 0
      await write(FilePart, { contents: contents.subarray(contents.length - rest), last })
    },
    close: () => void socket.destroy(),
  }
}

/**
 * They stay the same for as long as a sandbox exists. Every helper can tell, because a worker brings
 * its own one along, also to sandboxes that ran before it.
 */
const known = new Map<string, Promise<Folders>>()

export function foldersOf(sandbox: string): Promise<Folders> {
  const found = known.get(sandbox) ?? askFolders(sandbox)
  known.set(sandbox, found)
  // The next one asks again.
  found.catch(() => known.get(sandbox) === found && known.delete(sandbox))
  return found
}

async function askFolders(sandbox: string): Promise<Folders> {
  const { socket, replies } = await ask(sandbox, { askFolders: {} })
  socket.setTimeout(LONGEST_SILENCE, () => socket.destroy())
  try {
    for await (const { folders, problem } of replies) {
      if (problem !== undefined) throw new Refused(problem)
      if (!folders) continue
      const { workspace, home, programs } = folders
      if ([workspace, home, programs].every((path) => path.startsWith("/"))) return { workspace, home, programs }
    }
    throw new Error("The sandbox sent something damaged.")
  } finally {
    socket.destroy()
  }
}

/** Where a session works. */
export async function directoryOf({ sandbox, folder }: Place) {
  const { workspace } = await foldersOf(sandbox)
  return folder ? `${workspace}/${folder}` : workspace
}

/** Makes the folder of a session, unless it is there already. */
export async function makeFolder(place: Place) {
  const command = ["mkdir", "-p", await directoryOf(place)]
  const { replies } = await run(place.sandbox, { command, folder: "", environment: {}, input: false, group: "" })
  let said = ""
  for await (const { stderr, exit, problem } of replies) {
    if (stderr) said += Buffer.from(stderr).toString()
    if (problem !== undefined || exit) throw new Error(problem ?? said)
  }
}

/** Ends all commands of these groups, and everything they started, however they did that. */
export async function endGroups(sandbox: string, groups: string[]) {
  const { socket, replies } = await ask(sandbox, { end: { groups } })
  socket.setTimeout(LONGEST_SILENCE, () => socket.destroy())
  try {
    for await (const { problem } of replies) if (problem !== undefined) throw new Error(problem)
  } finally {
    socket.destroy()
  }
}

/** Follows all links on the way, also if there is nothing at the end. */
export async function resolvePath(sandbox: string, path: string, signal?: AbortSignal): Promise<Resolved> {
  const { socket, replies } = await ask(sandbox, { resolve: { path } }, signal)
  socket.setTimeout(LONGEST_SILENCE, () => socket.destroy())
  try {
    for await (const { resolved, problem } of replies) {
      if (problem !== undefined) throw new Refused(problem)
      if (resolved) return { path: resolved.path, folder: resolved.folder }
    }
    throw new Error("The sandbox sent something damaged.")
  } finally {
    socket.destroy()
  }
}

/** Every file where a session works. Those up to `withContents` bytes come with their contents. */
export async function* listFiles(place: Place, withContents = 0, signal?: AbortSignal): AsyncGenerator<File> {
  const path = await directoryOf(place)
  const { socket, replies } = await ask(place.sandbox, { listFiles: { path, withContents } }, signal)
  socket.setTimeout(LONGEST_SILENCE, () => socket.destroy())
  let count = 0
  let size = 0
  try {
    for await (const { file, problem } of replies) {
      if (problem !== undefined) throw new Refused(problem)
      if (!file) continue
      size += file.path.length + file.version.length + (withContents ? 0 : (file.contents?.length ?? 0))
      // The helper keeps to this, but it runs where the agent does.
      if (++count > MOST_FILES || size > LARGEST_LIST) throw new Error("The sandbox sent something damaged.")
      yield {
        path: file.path,
        link: file.kind === LINK,
        bytes: Number(file.bytes),
        version: Buffer.from(file.version).toString("hex"),
        // Reading it from the object itself skips the default, which is empty.
        contents: Object.hasOwn(file, "contents") && file.contents ? Buffer.from(file.contents) : undefined,
      }
    }
  } finally {
    socket.destroy()
  }
}

/** Returns nothing if it is larger, or can't be read. */
export async function readFile(place: Place, path: string, largest: number): Promise<Buffer | undefined> {
  // Text would be taken for base64, because this path can be any bytes.
  const full = Buffer.from(`${await directoryOf(place)}/${path}`)
  const { socket, replies } = await ask(place.sandbox, { readFile: { path: full } })
  socket.setTimeout(LONGEST_SILENCE, () => socket.destroy())
  try {
    const parts: Uint8Array[] = []
    let size = 0
    for await (const { contents, problem } of replies) {
      if (problem !== undefined) return undefined
      if (!contents) continue
      size += contents.length
      if (size > largest) return undefined
      parts.push(contents)
    }
    return Buffer.concat(parts)
  } finally {
    socket.destroy()
  }
}

type Bytes = {
  /** Fails if the connection ends first. */
  take: (length: number) => Promise<Buffer>
}

async function* replies(bytes: Bytes): AsyncGenerator<AnyReply> {
  while (true) {
    const length = (await bytes.take(4)).readUInt32BE()
    if (length > LARGEST_MESSAGE) throw new Error("The sandbox sent something damaged.")
    const reply = HelperReply.decode(await bytes.take(length)) as protobuf.Message & AnyReply & { body?: string }
    yield { [String(reply.body)]: reply[reply.body as keyof AnyReply] }
    if (["exit", "done", "problem", "resolved", "folders"].includes(String(reply.body))) return
  }
}

/** Opens a connection through the worker, which knows sandboxes by these names. */
async function connect(sandbox: string, signal?: AbortSignal): Promise<{ socket: net.Socket; bytes: Bytes }> {
  const socket = net.connect({ ...toWorker(), ...(signal ? { signal } : {}) })
  // Failures also end the reading below, which reports them.
  socket.on("error", () => {})
  const chunks = socket[Symbol.asyncIterator]() as AsyncIterator<Buffer>
  let buffer: Buffer = Buffer.alloc(0)
  const more = async () => {
    const { done, value } = await chunks.next()
    if (done) throw new Error("The connection to the sandbox was lost.")
    buffer = buffer.length ? Buffer.concat([buffer, value]) : value
  }
  const take = async (length: number) => {
    if (buffer.length < length) {
      // Joins once, or large messages would be copied for every small chunk.
      const parts = [buffer]
      let total = buffer.length
      while (total < length) {
        const { done, value } = await chunks.next()
        if (done) throw new Error("The connection to the sandbox was lost.")
        parts.push(value)
        total += value.length
      }
      buffer = Buffer.concat(parts)
    }
    const taken = buffer.subarray(0, length)
    buffer = buffer.subarray(length)
    return taken
  }
  try {
    socket.write(`CONNECT ${sandbox}.sandbox:80 HTTP/1.1\r\nHost: ${sandbox}.sandbox\r\n\r\n`)
    while (!buffer.includes("\r\n\r\n")) {
      if (buffer.length > LONGEST_HEAD) throw new Error("The sandbox sent something damaged.")
      await more()
    }
    const head = (await take(buffer.indexOf("\r\n\r\n") + 4)).toString()
    if (!/^HTTP\/1\.1 200 /.test(head)) {
      throw new Error(/^x-swarm-problem: (.*)\r$/im.exec(head)?.[1] ?? "The sandbox can't be reached.")
    }
    return { socket, bytes: { take } }
  } catch (error) {
    socket.destroy()
    throw error
  }
}
