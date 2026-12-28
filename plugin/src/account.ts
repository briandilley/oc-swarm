// Where this device is signed in. The token is as good as signing in, so the file and
// its folder are only for this person's account on the computer.

import { randomUUID } from "node:crypto"
import { constants } from "node:fs"
import { chmod, lstat, mkdir, open, rename, rm } from "node:fs/promises"
import { homedir } from "node:os"
import { join } from "node:path"

import type { Server } from "./certificate.ts"
import { isFingerprint, parseAddress } from "./server.ts"

export type Account = Server & {
  username: string
  token: string
  /** Where the server is instead, on this computer. */
  socket?: string
  /** The server's version when the person approved this device. Missing from before 7. */
  version?: number | undefined
}

export const folder = join(process.env.XDG_DATA_HOME || join(homedir(), ".local", "share"), "oc-swarm")
const file = join(folder, "device.json")

/**
 * In the container for phones, nobody signs in. The server knows whose OpenCode this is from the socket, which only
 * that person's Linux user can open. So there is no token that something here could give away.
 */
const socket = process.env.SWARM_PHONES_SOCKET
export const forPhones: Account | undefined = socket ? { server: "http://swarm", socket, username: "", token: "" } : undefined

/** Reads it every time, because another OpenCode may have signed in or out. */
export async function load(): Promise<Account | undefined> {
  if (forPhones) return forPhones
  try {
    const opened = await open(file, constants.O_RDONLY | constants.O_NOFOLLOW)
    try {
      const { server, fingerprint, username, token, version } = JSON.parse(await opened.readFile("utf8"))
      if (typeof username !== "string" || typeof token !== "string") return
      if (fingerprint !== undefined && !isFingerprint(fingerprint)) return
      return { server: parseAddress(String(server)), fingerprint, username, token, version: typeof version === "number" ? version : undefined }
    } finally {
      await opened.close()
    }
  } catch {
    // Missing or damaged. Signing in again fixes both.
    return
  }
}

/** Whether there surely is none. A file that can't be read right now says nothing about that. */
export const isMissing = () =>
  lstat(file).then(
    () => false,
    (error) => error.code === "ENOENT",
  )

export async function save(account: Account) {
  await prepare()
  const unfinished = `${file}.${randomUUID()}`
  try {
    const opened = await open(unfinished, "wx", 0o600)
    try {
      await opened.writeFile(JSON.stringify(account))
    } finally {
      await opened.close()
    }
    await rename(unfinished, file)
  } catch (error) {
    await rm(unfinished, { force: true })
    throw error
  }
}

/** Makes the private folder, or fails if someone else controls it. */
export async function prepare(here = folder) {
  await mkdir(here, { recursive: true, mode: 0o700 })
  const found = await lstat(here)
  if (!found.isDirectory() || found.uid !== process.getuid?.()) throw new Error(`${here} isn't your own folder`)
  await chmod(here, 0o700)
}

/** Forgets this account, unless another OpenCode has signed in again since. Says whether it
 * was still there, which is so only once. */
export async function forget(account: Account) {
  if ((await load())?.token !== account.token) return false
  try {
    await rm(file)
    return true
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return false
    throw error
  }
}
