// Makes pictures smaller, for OpenCode and for this daemon. Runs in a thread of its own, which
// gives all of its memory back once it ends. It takes the place of OpenCode's, which would open
// pictures of any size.

import { type PhotonNormalize, PhotonNormalize as Photon } from "@opencode/core/image/photon-normalize"
import { parentPort } from "node:worker_threads"

import { MOST_PIXELS, sizeOf } from "./picture-size"

type Request = { content: PhotonNormalize.Content; limits: Parameters<typeof Photon.normalize>[2] }

const port = parentPort
if (!port) throw new Error("This only works in a thread.")
const photon = await Photon.load()

function resize({ content, limits }: Request): PhotonNormalize.Result {
  const bytes = Buffer.from(content.content, "base64")
  const size = sizeOf(bytes)
  if (!size) return { _tag: "DecodeError" }
  const { width, height } = size
  if (width * height > MOST_PIXELS) {
    const { maxWidth, maxHeight, maxBase64Bytes: maxBytes } = limits
    return { _tag: "SizeError", width, height, bytes: bytes.length, maxWidth, maxHeight, maxBytes }
  }
  return Photon.normalize(photon, content, limits)
}

port.on("message", (request: Request) => port.postMessage({ _tag: "Done", result: resize(request) }))
port.postMessage({ _tag: "Ready" })
