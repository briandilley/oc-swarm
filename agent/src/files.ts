// What an agent hears about the files that its owner added to a prompt. They are in the sandbox
// already, where its tools can open them. Pictures it also sees. Nobody here knows which models
// can, so for the others the service refuses them. See `refusals.ts`.

import type { Photon } from "@opencode/core/image/photon"
import { Effect, Exit } from "effect"
import { writeFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { fileURLToPath, pathToFileURL } from "node:url"
import photonWasm from "swarm:photon-wasm"
import photonWorker from "swarm:photon-worker"

import { directoryOf, readFile } from "./helper"
import type { Place } from "./ids"
import { isOtherPicture, sizeOf } from "./picture-size"

export type PromptFile = {
  name: string
  /** From the folder of the session. */
  path: string
  bytes: number
}

/** What became of a picture, for the history. */
export type Picture = "shown" | keyof typeof NOT_SHOWN

/** What the agent hears instead of seeing it. */
const NOT_SHOWN = {
  large: "This picture has too many pixels to show. To see it, make a smaller copy and read that.",
  damaged: "This picture is damaged, so it can't be shown.",
  kind: "This kind of picture can't be shown. To see it, make a copy as a JPEG and read that.",
}

export type FileEntry = { name: string; bytes: number; picture?: Picture }

type Attachment = {
  uri: string
  name?: string
  description?: string
  source?: { type: "uri"; uri: string }
}

/** What OpenCode gets for the files of a prompt, and what the history says about them. */
export type Attached = { files: Attachment[]; entries: FileEntry[] }

type WithFiles = Place & { id: string; files: PromptFile[] }

/** The same as in OpenCode. It fits what the services take, also with many pictures. */
const LIMITS = { autoResize: true, maxWidth: 2000, maxHeight: 2000, maxBase64Bytes: 5 * 1024 * 1024 }
/** Of a picture. Files can have more, but they stay in the sandbox. */
const LARGEST = 20 * 1024 * 1024
/** How long they stay here for a prompt that may not come again. */
const KEPT_FOR = 5 * 60_000

/**
 * Puts what makes pictures smaller next to this program, where OpenCode looks for it. Without it,
 * OpenCode would send pictures that are too large or damaged, and the service would refuse them
 * in each later turn too. Has to come before OpenCode starts.
 */
export function addResizer() {
  const folder = dirname(fileURLToPath(import.meta.url))
  const wasm = join(folder, "photon_rs_bg.wasm")
  writeFileSync(wasm, photonWasm)
  writeFileSync(join(folder, "photon-worker.js"), photonWorker)
  process.env.OPENCODE_PHOTON_WASM_PATH = wasm
}

export class Files {
  /** By prompt. Missing contents are still on their way. */
  private readonly ready = new Map<string, Attached | undefined>()
  private resizer: Promise<ReturnType<typeof Photon.makeWith>> | undefined

  constructor(private readonly say: (message: string) => void) {}

  /**
   * Returns nothing if that takes longer, and calls `done` once it is worth asking again. Making
   * a photo smaller takes seconds, and the server has other sessions too.
   */
  of(prompt: WithFiles, done: () => void): Attached | undefined {
    if (!prompt.files.length) return { files: [], entries: [] }
    if (this.ready.has(prompt.id)) return this.ready.get(prompt.id)
    this.ready.set(prompt.id, undefined)
    this.attach(prompt).then(
      (attached) => {
        this.ready.set(prompt.id, attached)
        setTimeout(() => this.ready.delete(prompt.id), KEPT_FOR).unref()
        done()
      },
      // The server sends the prompt again, and then this starts over.
      (error) => {
        this.ready.delete(prompt.id)
        this.say(`can't read the files of a prompt: ${error}`)
      },
    )
    return undefined
  }

  /** Once the agent has the prompt. */
  forget = (prompt: string) => void this.ready.delete(prompt)

  private async attach(prompt: WithFiles): Promise<Attached> {
    const attached: Attached = { files: [], entries: [] }
    const directory = await directoryOf(prompt)
    for (const file of prompt.files) {
      const { name, bytes } = file
      const path = `${directory}/${file.path}`
      const seen = await this.look(prompt, file)
      if (seen && "data" in seen) {
        // OpenCode shows the agent where this is, and then the picture.
        const source = { type: "uri" as const, uri: pathToFileURL(path).href }
        attached.files.push({ uri: `data:${seen.mime};base64,${seen.data}`, name, source })
        attached.entries.push({ name, bytes, picture: "shown" })
        continue
      }
      // OpenCode shows the agent this name, the description and what is in here. It stays out of
      // the text of the prompt, which is what its owner wrote.
      const why = seen ? NOT_SHOWN[seen.not] : "Its contents aren't shown here, so open it with your tools."
      attached.files.push({ uri: "data:text/plain;base64,", name: path, description: `${bytes} bytes. ${why}` })
      attached.entries.push({ name, bytes, ...(seen ? { picture: seen.not } : {}) })
    }
    return attached
  }

  /** Returns nothing for anything but pictures. */
  private async look(
    place: Place,
    { path, bytes: length }: PromptFile,
  ): Promise<{ mime: string; data: string } | { not: keyof typeof NOT_SHOWN } | undefined> {
    // A recording would be read up to there for nothing.
    if (length > LARGEST) return undefined
    const bytes = await readFile(place, path, LARGEST)
    if (!bytes) return undefined
    const size = sizeOf(bytes)
    if (!size) return isOtherPicture(bytes) ? { not: "kind" } : undefined
    this.resizer ??= import("@opencode/core/image/photon").then(({ Photon }) => Effect.runPromise(Photon.make))
    const resize = await this.resizer
    const content = { uri: path, content: bytes.toString("base64"), encoding: "base64" as const, mime: size.mime }
    const exit = await Effect.runPromiseExit(resize(path, content, LIMITS))
    if (Exit.isSuccess(exit)) return { mime: exit.value.mime, data: exit.value.content }
    return { not: String(exit.cause).includes("SizeError") ? "large" : "damaged" }
  }
}
