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
  // It also lists one that doesn't load. Nothing was missed then, unless it only missed that the old one is gone: that
  // still runs, and the new one failed as its duplicate.
  const known = data.find(({ source }) => source.type === "package" && source.target === plugin)
  const old = known?.state.status === "failed" ? data.find(({ id, state }) => id && id === known.id && state.status !== "failed")?.source : undefined
  if (known && old?.type !== "package") return false
  const read = await client.config.get({ location })
  // A file that is new has only its folder there.
  const files = read.flatMap(({ type, path }) => (!path ? [] : type === "document" ? [path] : NAMES.map((name) => join(path, name))))
  const texts = await Promise.all([...new Set(files)].map((file) => readFile(file, "utf8").catch(() => "")))
  const has = (one: string) => texts.some((text) => text.replace(COMMENTS, "$1").includes(JSON.stringify(one)))
  return has(plugin) && !(old?.type === "package" && has(old.target))
}
