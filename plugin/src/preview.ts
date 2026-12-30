// What `/swarm-preview` says when the page of a session can't show its site.

import type { OpenSession } from "./server.ts"

/** Returns a title and a text, or nothing if the page can show it. `shows` is what the server says about itself. */
export function whyNoPreview(now: Pick<OpenSession, "endedBecause" | "state">, shows: boolean | undefined): [string, string] | undefined {
  if (now.endedBecause) return ["No preview", now.endedBecause]
  if (now.state === "cloning" || now.state === "notCloned")
    return ["No preview yet", "The agent has no repository yet, so there is nothing to see."]
  if (shows) return
  const why =
    shows === undefined
      ? "This server is too old for that. Its administrator has to update it."
      : "This server can't show previews yet. If it has a domain, they need another one, which an administrator has to set up."
  return ["No previews yet", `${why} To use a port on this computer instead, run /swarm-ports.`]
}
