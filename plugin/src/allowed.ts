// Which questions about shared tools the person answered with yes on this device. The server says that too, but
// whoever has only the device's token could have told it so from elsewhere. Questions show in a terminal and
// in OpenCode's server, which are two programs. So this is a file next to the device's token.

import { randomUUID } from "node:crypto"
import { constants } from "node:fs"
import { open, rename, rm } from "node:fs/promises"
import { join } from "node:path"

import { folder as usual, prepare } from "./account.ts"

const MOST = 1_000
/** Then only the last ones stay. */
const LARGEST = 100_000
const fileIn = (folder: string) => join(folder, "allowed")

async function lines(folder: string) {
  try {
    const opened = await open(fileIn(folder), constants.O_RDONLY | constants.O_NOFOLLOW)
    try {
      return (await opened.readFile("utf8")).split("\n").filter(Boolean)
    } finally {
      await opened.close()
    }
  } catch {
    return []
  }
}

/** What was said last counts. */
export const isAllowed = async (question: string, folder = usual) =>
  (await lines(folder)).findLast((line) => line === question || line === `!${question}`) === question

/** Remembers it before the server hears of it. */
export const allow = (question: string, folder = usual) => note(question, "", folder)

/** The yes never arrived, so the person is asked again. Until then, nobody else may use it. */
export const takeBack = (question: string, folder = usual) => note(question, "!", folder)

async function note(question: string, sign: "" | "!", folder: string) {
  if (!/^[\w-]{1,100}$/.test(question)) throw new Error("the server asked something without a proper ID")
  await prepare(folder)
  // Two programs can add something at once this way.
  const opened = await open(fileIn(folder), constants.O_WRONLY | constants.O_APPEND | constants.O_CREAT | constants.O_NOFOLLOW, 0o600)
  let size: number
  try {
    await opened.write(`${sign}${question}\n`)
    size = (await opened.stat()).size
  } finally {
    await opened.close()
  }
  if (size <= LARGEST) return
  const last = (await lines(folder)).slice(-MOST)
  // It can't be read right now, so it can wait.
  if (!last.length) return
  const unfinished = `${fileIn(folder)}.${randomUUID()}`
  try {
    const next = await open(unfinished, "wx", 0o600)
    try {
      await next.writeFile(`${last.join("\n")}\n`)
    } finally {
      await next.close()
    }
    await rename(unfinished, fileIn(folder))
  } catch (error) {
    await rm(unfinished, { force: true })
    throw error
  }
}
