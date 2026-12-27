// Opens pages of the swarm in the person's browser, in the way that their system does it.

import { spawn } from "node:child_process"
import { setTimeout as sleep } from "node:timers/promises"

/** Some openers only end together with the browser. */
const LONGEST_START = 3_000
const OPENERS: Partial<Record<NodeJS.Platform, [string, ...string[]]>> = {
  darwin: ["open"],
  win32: ["rundll32", "url.dll,FileProtocolHandler"],
}

/** Returns whether that seems to have worked. It can't where there is no screen, such as over SSH. */
export async function openInBrowser(address: string): Promise<boolean> {
  const { protocol, href } = new URL(address)
  if (protocol !== "https:" && protocol !== "http:") return false
  const [opener, ...options] = OPENERS[process.platform] ?? ["xdg-open"]
  const program = spawn(opener, [...options, href], { detached: true, stdio: "ignore" })
  program.unref()
  const over = new Promise<boolean>((resolve) => {
    program.on("error", () => resolve(false))
    program.on("exit", (code) => resolve(code === 0))
  })
  return Promise.race([over, sleep(LONGEST_START, true, { ref: false })])
}
