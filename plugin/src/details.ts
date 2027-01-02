import type { Versions } from "./about.ts"
import { pathOfBot } from "./bots.ts"
import { modelNameOf, type OpenSession } from "./server.ts"
import { stateOf } from "./state.ts"
import { inLine } from "./text.ts"
import { inWords, tokensOf } from "./used.ts"
import { commandsOf } from "./without-asking.ts"

const RELOAD =
  "OpenCode missed that its settings have the server's version of this plugin. Run this and then open OpenCode again. If a local agent is asking " +
  "you something, that question is cancelled. Everything else goes on"

/** What OpenCode itself doesn't show of a remote session, and where the rest is. */
export function detailsOf(now: OpenSession, server: string, swarm: Versions = {}) {
  const why = now.endedBecause ?? now.problem ?? now.stoppedBecause ?? now.stoppedNote ?? now.sandboxNote
  const { label } = stateOf(now)
  const isUsed = now.used && tokensOf(now.used) > 0
  const versions = [swarm.server && `${swarm.server} on the server`, swarm.here && `${swarm.here} in this plugin`].filter(Boolean).join(", ")
  const lines: [name: string, value: string | false | null | undefined][] = [
    ["Bot", now.bot && `${now.bot.name} in ${now.bot.service}. Its page has the model, and when it asks`],
    ["State", why ? `${label}. ${why}` : label],
    ["Machine", now.machineName],
    ["Repository", now.repository ?? "None, it began with an empty folder"],
    ["Branch", now.repository && (now.branch ?? "The usual one of the repository")],
    [
      "Commands",
      now.withoutAsking !== undefined && [commandsOf(now.withoutAsking), !now.withoutAsking && now.asksBecause].filter(Boolean).join(". "),
    ],
    ["Model", modelNameOf(now)],
    ["Next prompt", now.next && `${modelNameOf(now.next)} (${now.next.connection})`],
    ["Used so far", isUsed && inWords(now.used!)],
    ["OpenCode Swarm", swarm.isMissing ? `${versions}. npm doesn't have the server's version` : versions],
  ]
  const { bot } = now
  const links = [
    // First, because OpenCode's dialog doesn't scroll, and a small terminal cuts off the rest.
    swarm.update && ["To give this plugin the version of the server, run this and then open OpenCode again", swarm.update],
    swarm.isMissed && [RELOAD, "opencode reload"],
    [`This session on the web${bot ? "" : ", with what its agent was told about where it works"}`, `${server}/sessions/${now.id}`],
    bot && ["Its bot", `${server}${pathOfBot(bot)}`],
    !bot && now.sandboxId &&
      !now.endedBecause && ["Its sandbox, with files and terminals", `${server}/sandboxes/${now.sandboxId}`],
    !bot && now.machineId && ["Your sandboxes on this machine", `${server}/machines/${now.machineId}`],
  ].filter(Boolean) as [string, string][]
  return [
    lines
      .filter(([, value]) => value)
      .map(([name, value]) => `${name}: ${inLine(value as string)}`)
      .join("\n"),
    // Each address has a line of its own, so that a terminal can open it.
    ...links.map(([name, address]) => `${name}:\n${address}`),
  ].join("\n\n")
}
