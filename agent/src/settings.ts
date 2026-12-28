// How OpenCode runs in here, for people's agents and for the check of a new version.

import type { Plugin } from "@opencode/plugin/effect/plugin"
import type { OpenCode } from "@opencode/sdk/effect"
import { join } from "node:path"

import { LEAVE_FOLDER } from "./borders"
import { providers } from "./sandbox"
import { SHARED } from "./shared"

/** Everything else is refused, including tools that newer versions add. */
export const TOOLS = ["edit", "glob", "grep", "read", "skill", "subagent", "write"]
/** Its owner decides each time. Even in a sandbox, commands can send files elsewhere. */
const ASK_FIRST = "shell"

/** `data` is the folder with OpenCode's database. */
export const settings = (
  data: string,
  plugins: Plugin[],
  say: (message: string) => void,
): OpenCode.CreateOptions => ({
  database: { path: join(data, "opencode.db") },
  events: { persist: true },
  models: { fetch: false },
  plugins,
  workspaceProviders: providers,
  // Nothing from a project may change how the daemon works. What it may tell agents
  // comes from the plugin for that.
  config: {
    directory: join(data, "config"),
    claude: false,
    project: false,
    content: JSON.stringify({
      update: "disable",
      permissions: [
        { action: "*", resource: "*", effect: "deny" },
        ...TOOLS.map((action) => ({ action, resource: "*", effect: "allow" })),
        // The server asks about these before it passes them on.
        { action: SHARED, resource: "*", effect: "allow" },
        // The plugin for folders decides when that is needed.
        ...[ASK_FIRST, LEAVE_FOLDER].map((action) => ({ action, resource: "*", effect: "ask" })),
      ],
    }),
  },
  instructions: { claude: false },
  log: {
    level: "warn",
    emit: ({ level, message, attributes, cause }) =>
      say(`${level} ${message} ${JSON.stringify(attributes ?? {})} ${cause ?? ""}`),
  },
})
