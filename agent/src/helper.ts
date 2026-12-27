// Asks the helper in one of this person's sandboxes to do something. The worker
// passes this on, after checking whose sandbox it is.

import net from "node:net"

import protobuf from "protobufjs"

import definitions from "../../crates/protocol/proto/swarm/v1/sandbox.proto"

const { root } = protobuf.parse(definitions)
const HelperRequest = root.lookupType("swarm.v1.HelperRequest")
const HelperReply = root.lookupType("swarm.v1.HelperReply")
const FilePart = root.lookupType("swarm.v1.FilePart")

const LARGEST_MESSAGE = 1024 * 1024
const LONGEST_HEAD = 16 * 1024
const PART = 256 * 1024

export type Run = {
  command: readonly string[]
  folder: string
  environment: Record<string, string>
  /** Whether `send` follows. */
  input: boolean
}

export type Reply = { stdout?: Uint8Array; stderr?: Uint8Array; exit?: number; problem?: string }

/** Closing it stops the command. */
export type Running = {
  replies: AsyncGenerator<Reply>
  /** The last part ends the input. */
  send: (contents: Uint8Array, last: boolean) => Promise<void>
  close: () => void
}

export async function run(sandbox: string, run: Run): Promise<Running> {
  const { socket, bytes } = await connect(sandbox)
  const write = (type: protobuf.Type, message: object) => {
    const body = type.encode(type.create(message)).finish()
    const frame = Buffer.alloc(4 + body.length)
    frame.writeUInt32BE(body.length)
    frame.set(body, 4)
    return new Promise<void>((resolve, reject) =>
      socket.write(frame, (error) => (error ? reject(error) : resolve())),
    )
  }
  await write(HelperRequest, { run })
  return {
    replies: replies(bytes),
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

type Bytes = {
  /** Fails if the connection ends first. */
  take: (length: number) => Promise<Buffer>
}

async function* replies(bytes: Bytes): AsyncGenerator<Reply> {
  while (true) {
    const length = (await bytes.take(4)).readUInt32BE()
    if (length > LARGEST_MESSAGE) throw new Error("The sandbox sent something damaged.")
    const reply = HelperReply.decode(await bytes.take(length)) as protobuf.Message & Reply & { body?: string }
    yield { [String(reply.body)]: reply[reply.body as keyof Reply] }
    if (reply.body === "exit" || reply.body === "problem") return
  }
}

/** Opens a connection through the proxy, which knows sandboxes by these names. */
async function connect(sandbox: string): Promise<{ socket: net.Socket; bytes: Bytes }> {
  const proxy = new URL(process.env.http_proxy ?? "http://127.0.0.1")
  const socket = net.connect({ host: proxy.hostname, port: Number(proxy.port) })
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
