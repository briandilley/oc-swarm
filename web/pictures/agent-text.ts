// What agents are told, with the standard text as it is.

import { readFileSync } from "node:fs"

import type { AgentText } from "../src/api.ts"

const SERVER = new URL("../../crates/server/src/", import.meta.url)
const standard = readFileSync(new URL("agent_text/standard.md", SERVER), "utf8").trim()
/** As the server says it of a container. */
const EXAMPLE: Record<string, string> = {
  machine: "Workshop",
  sandbox:
    "Your commands run in a sandbox: a Debian 13 container with 2 cores and 4 GB of memory. It isn't the user's own computer, and you can't see files there.",
  folder: "/workspace/0a1b2c3d",
  install: "You're root here, so install what you need, for example with `apt-get update && apt-get install -y …`.",
  versions: "For other versions of languages, use `mise` or `uv`.",
  keeps: "What you install stays until the user resets the sandbox. If a project always needs something, suggest adding it to the machine's setup script.",
  network: "You can reach the internet.",
  videos: "From videos, take single pictures with `ffmpeg` first.",
  running:
    "**Programs that keep running,** such as a web server, end when the sandbox goes to sleep after a while without work. The user can open their pages from the sandbox's page in the swarm.",
}
const facts = readFileSync(new URL("agent_text/facts.rs", SERVER), "utf8")
const [, list = ""] = /PLACEHOLDERS[^=]*= \[([^]*?)\n\];/.exec(facts) ?? []
const placeholders = [...list.matchAll(/\(\s*"(\w+)",\s*"([^"]+)"/g)].map(([, name, about]) => ({ name: name!, about: about! }))

export const agentText: AgentText = { text: standard, own: false, standardChanged: false, standard, placeholders, machines: [] }
export const preview = { told: standard.replace(/\{([a-z]+)\}/g, (_, name: string) => EXAMPLE[name]!), problem: null }
