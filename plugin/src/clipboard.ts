// Reads a picture from the clipboard. A terminal only pastes text, so this asks the system. It
// runs only when the person wants to paste, and never asks for anything else than a picture.

// All of it, because the plugin wouldn't even start in an OpenCode where this one is missing.
import * as terminal from "@opentui/core"

const ENDINGS = { "image/png": "png", "image/jpeg": "jpg", "image/webp": "webp", "image/gif": "gif" }
/** The program that has the picture may have to make it first. */
const SLOWEST = 10_000

export type Picture = { name: string; contents: Uint8Array<ArrayBuffer> }

/** The picture in the clipboard, or why there is none. It can also be out of reach because there
 * is only something else in it. */
export async function pictureInClipboard(
  largest: number,
): Promise<Picture | "none" | "large" | "unreachable"> {
  if (!terminal.createHostClipboard) return "unreachable"
  const clipboard = terminal.createHostClipboard({ maxReadBytes: largest, timeoutMs: SLOWEST })
  try {
    const read = await clipboard.read({ preferredTypes: ["image/png", "image/jpeg", "image/webp", "image/gif"] })
    if (read.status === "empty") return "none"
    if (read.status === "limit-exceeded") return "large"
    if (read.status !== "read") return "unreachable"
    const { mimeType, bytes } = read.representation
    const ending = Object.hasOwn(ENDINGS, mimeType) ? ENDINGS[mimeType as keyof typeof ENDINGS] : undefined
    return ending && bytes.length ? { name: `clipboard.${ending}`, contents: new Uint8Array(bytes) } : "none"
  } finally {
    await clipboard.dispose()
  }
}
