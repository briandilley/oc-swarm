// Which version of the swarm this plugin is from. It runs from a copy of the repository, whose script
// `version` knows that.

import { execFile } from "node:child_process"
import { fileURLToPath } from "node:url"

const top = fileURLToPath(new URL("../..", import.meta.url)).replace(/[\\/]$/, "")
const PATIENCE = 5_000
/** What `./update` takes. A server could also have changes that nobody else can get. */
const CAN_BE_FETCHED = /^\d+\.\d+\.\d+(-beta\.\d+)?(\+(\d+\.)?[0-9a-f]{8,40})?$/

export type Versions = {
  /** Missing on older servers. */
  server?: string
  /** Missing where there is no Git, and in copies that didn't come from there. */
  here?: string
  /** What gives the plugin the version of its server, if it has another one. */
  update?: string
}

/** Runs the script of a copy, and says nothing if that doesn't work. */
const run = (folder: string, ...args: string[]) =>
  new Promise<string | undefined>((done) => {
    const options = { timeout: PATIENCE, windowsHide: true } as const
    execFile("/bin/sh", [`${folder}/version`, ...args], options, (error, text) => done(error ? undefined : text.trim()))
  })

/** Something that people can copy into a terminal. */
const quoted = (path: string) => (/^[\w./-]+$/.test(path) ? path : `'${path.replaceAll("'", `'\\''`)}'`)

export async function versionsWith(server: string | undefined, folder = top): Promise<Versions> {
  const said = await run(folder)
  const here = said === "unknown" ? undefined : said
  if (!server || !here || !CAN_BE_FETCHED.test(server)) return { server, here }
  // A stable version and the beta that it was are the same source with two names.
  const isSame = (await run(folder, "--is", server)) !== undefined
  return { server, here, ...(!isSame && { update: `${quoted(`${folder}/update`)} ${server}` }) }
}
