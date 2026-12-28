// Finds files on this computer by what someone pasted. Terminals paste the path of a file that
// is dropped on them, each in its own way.

import { constants } from "node:fs"
import { open, realpath, stat } from "node:fs/promises"
import { posix, win32 } from "node:path"
import { setTimeout as sleep } from "node:timers/promises"
import { fileURLToPath } from "node:url"

import { Problem } from "./server.ts"
import { bytes, inLine } from "./text.ts"

/** The same limits as the server has. */
export const MOST = 10
export const LARGEST = 20 * 1024 ** 2
export const TOO_MANY = `A prompt can have up to ${MOST} files.`
/** Far more than a few paths need. Anything longer is only text. */
const LONGEST = 20_000
const SLOWEST = 5_000

/** What stands for a file in a prompt. */
export const LABELS = /\[File \d+: [^\]\n]+\]/g

/** An ordinary file. */
export type Found = {
  path: string
  /** Where its links lead. */
  real: string
}

/** Every way to read a text as nothing but absolute paths. */
export function pathsIn(text: string, system: NodeJS.Platform = process.platform): string[][] {
  const typed = text.trim()
  if (!typed || typed.length > LONGEST || /[\0\x1b]/.test(typed)) return []
  const lines = typed.split(/[\r\n]+/).map((line) => line.trim())
  const readings = [lines, wordsOf(typed, system)]
  return readings.flatMap((words) => {
    const paths = words?.map((word) => pathOf(word, system))
    return paths?.every((path) => path !== undefined) ? [paths] : []
  })
}

/** Separates words as a shell does. */
function wordsOf(text: string, system: NodeJS.Platform): string[] | undefined {
  const words: string[] = []
  const escapes = system !== "win32"
  let word: string | undefined
  let quote = ""
  for (let at = 0; at < text.length; at += 1) {
    const one = text[at]!
    if (escapes && one === "\\" && quote !== "'") word = (word ?? "") + (text[(at += 1)] ?? "")
    else if (quote ? one === quote : one === '"' || (escapes && one === "'")) {
      quote = quote ? "" : one
      word ??= ""
    } else if (!quote && /[ \t\r\n]/.test(one)) {
      if (word !== undefined) words.push(word)
      word = undefined
    } else word = (word ?? "") + one
  }
  if (quote) return
  return word === undefined ? words : [...words, word]
}

/** Nothing if it isn't an absolute path, or if looking there would do more than that. */
function pathOf(word: string, system: NodeJS.Platform): string | undefined {
  const windows = system === "win32"
  let path = word
  if (/^file:\/\//i.test(word)) {
    try {
      if (!["", "localhost"].includes(new URL(word).hostname)) return
      path = fileURLToPath(word.replace(/^file:\/\/localhost/i, "file://"), { windows })
    } catch {
      return
    }
  }
  if (windows) {
    // Others are on the network, where looking would sign in with the person's name, or devices.
    return /^[a-z]:[\\/]/i.test(path) ? win32.normalize(path) : undefined
  }
  if (!posix.isAbsolute(path)) return
  const plain = posix.normalize(path)
  return isSpecial(plain) ? undefined : plain
}

const isSpecial = (path: string) => /^\/+(dev|proc|sys)(\/|$)/.test(path)

/** The files with these paths. Nothing unless all of them are ordinary files. */
export async function find(paths: string[]): Promise<Found[] | undefined> {
  if (paths.length > 10 * MOST) return
  const looks = Promise.all(paths.map(look))
  // Such as on a network drive that is gone.
  const found = await Promise.race([looks, sleep(SLOWEST, undefined, { ref: false })])
  return found?.every((one) => one !== undefined) ? found : undefined
}

async function look(path: string): Promise<Found | undefined> {
  try {
    const real = await realpath(path)
    if (process.platform !== "win32" && isSpecial(real)) return
    return (await stat(real)).isFile() ? { path, real } : undefined
  } catch {
    return
  }
}

const SECRETS = /^(id_.*|credentials.*|kubeconfig(\..*)?|.*\.(env|pem|key|ppk|p12|pfx|kdbx|keystore|jks|ovpn|tfvars|tfstate))$/i

/** Whether this looks like it holds secrets, by its name or by where it is. */
export const looksSecret = ({ path, real }: Found) =>
  [path, real].some((one) => {
    const parts = one.split(/[\\/]/).filter(Boolean)
    const isHidden = parts.some((part) => part.startsWith(".") || part.toLowerCase() === "keychains")
    return isHidden || SECRETS.test(parts.at(-1) ?? "")
  })

export const nameOf = ({ path }: Found) => (process.platform === "win32" ? win32 : posix).basename(path)

/** Reads a file, unless it has more than this many bytes. */
export async function contentsOf(file: Found, room: number): Promise<Uint8Array<ArrayBuffer>> {
  const name = inLine(nameOf(file))
  try {
    // It may be something else by now, and opening that mustn't wait or follow a link.
    const flags = constants.O_RDONLY | (constants.O_NONBLOCK ?? 0) | (constants.O_NOFOLLOW ?? 0)
    await using opened = await open(file.real, flags)
    const info = await opened.stat()
    if (!info.isFile()) throw new Problem(`${name} isn't a file any more.`)
    if (info.size > room) throw new Problem(tooLarge(name, info.size))
    const contents = new Uint8Array(info.size)
    let have = 0
    while (have < contents.length) {
      const { bytesRead } = await opened.read(contents, have, contents.length - have)
      if (!bytesRead) break
      have += bytesRead
    }
    return contents.slice(0, have)
  } catch (error) {
    if (error instanceof Problem) throw error
    const { code } = error as { code?: unknown }
    const denied = code === "EACCES" || code === "EPERM"
    throw new Problem(denied ? `This computer doesn't let OpenCode read ${name}.` : `${name} can't be read.`)
  }
}

const tooLarge = (name: string, size: number) => `${size > LARGEST ? `${name} has ${bytes(size)}. ` : ""}${TOO_LARGE}`

export const TOO_LARGE =
  "The files of a prompt can have up to 20 MB together. " +
  "Upload larger ones to the sandbox on the server's web pages, and tell the agent where they are."
