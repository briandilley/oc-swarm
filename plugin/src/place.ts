// Where people list this plugin in OpenCode's settings. It was in `cli.json` before, which only
// loads the terminal's part. A line in `opencode.json` loads both parts.

import type { Context } from "@opencode/plugin/tui/context"
import { readFile, realpath } from "node:fs/promises"
import { homedir } from "node:os"
import { join, resolve } from "node:path"
import { setTimeout as sleep } from "node:timers/promises"
import { fileURLToPath } from "node:url"

const settings = join(process.env.XDG_CONFIG_HOME || join(homedir(), ".config"), "opencode")
const ours = fileURLToPath(new URL("..", import.meta.url)).replace(/[\\/]$/, "")

/** With a line in both files, the terminal's part starts before the other one. In milliseconds. */
const OTHER_STARTS = 10_000
/** Long enough to read where the line goes. */
const SHOWN = 30_000

/** Whether `cli.json` names our folder. The file may have comments. */
async function isInOldPlace() {
  const text = await readFile(join(settings, "cli.json"), "utf8").catch(() => "")
  const folder = await realpath(ours)
  for (const [, name] of text.matchAll(/"([^"\n]+)"/g)) {
    const path = resolve(settings, name!.replace(/^~(?=[\\/])/, homedir()))
    if ((await realpath(path).catch(() => "")) === folder) return true
  }
  return false
}

/** Tells people once how to move the line. This never changes their settings. */
export async function checkPlace({ client, storage, ui }: Context, id: string, directory: string, stopped: AbortSignal) {
  const [told, change] = storage.store("moving", { initial: { told: false } })
  if (!(await isInOldPlace())) return
  await sleep(OTHER_STARTS, undefined, { signal: stopped })
  const { data } = await client.plugin.list({ location: { directory } })
  if (stopped.aborted || told.told || data.some((one) => one.id === id && one.features.server)) return
  ui.toast.show({
    title: "OpenCode Swarm has to move in your settings",
    message:
      `Add this to "plugins" in ${join(settings, "opencode.json")}:\n"${ours}"\n` +
      "Then remove it from cli.json in the same folder. Until then, the plugin works as before, without its new parts.",
    variant: "warning",
    duration: SHOWN,
  })
  await change((draft) => void (draft.told = true))
}
