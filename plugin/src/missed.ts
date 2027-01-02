// Whether OpenCode missed that someone changed its settings. It reads them again when it hears of a change, and doesn't
// always hear of one on Linux. Until it loads everything again, it goes on with what was there before.

import type { Context } from "@opencode/plugin/tui/context"
import { readFile } from "node:fs/promises"
import { join } from "node:path"

const NAMES = ["opencode.json", "opencode.jsonc"]
/** What is in quotes stays, such as the two slashes of an address. */
const COMMENTS = /("(?:\\.|[^"\\])*")|\/\/.*|\/\*[\s\S]*?\*\//g

/** Whether the settings have a plugin that OpenCode doesn't know of. */
export async function misses(client: Context["client"], directory: string, plugin: string) {
  const location = { directory }
  const { data } = await client.plugin.list({ location })
  // OpenCode has plugins of its own, so it hasn't loaded any yet if there are none.
  if (!data.length) return false
  // It also lists one that doesn't load. Nothing was missed then.
  if (data.some(({ source }) => source.type === "package" && source.target === plugin)) return false
  const read = await client.config.get({ location })
  // A file that is new has only its folder there.
  const files = read.flatMap(({ type, path }) => (!path ? [] : type === "document" ? [path] : NAMES.map((name) => join(path, name))))
  for (const file of new Set(files)) {
    const text = await readFile(file, "utf8").catch(() => "")
    if (text.replace(COMMENTS, "$1").includes(JSON.stringify(plugin))) return true
  }
  return false
}
