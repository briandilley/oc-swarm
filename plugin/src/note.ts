// What a session on a machine says above the prompt, next to what its answers say. Only one thing at a time, and first
// what keeps it from going on until somebody does something.

import { pathOfBot } from "./bots.ts"
import { missed } from "./conversation.ts"
import type { OpenSession } from "./server.ts"

/** With `needed`, nothing goes on until somebody does something. */
export type Note = { text: string; needed?: true }

type Around = {
  /** Whether an answer is still open in OpenCode. */
  works: boolean
  /** Whether the server can't be reached right now. */
  lost: boolean
  /** Whether it hasn't heard yet that the person stopped the agent. */
  stops: boolean
  /** Why the server doesn't show the session any more, such as after someone deleted it. */
  refused: string | undefined
  /** Whether the agent has been getting ready for longer than usual. */
  slow: boolean
  /** The problem that the last answer ended with, or nothing. */
  told: string
  /** Whether the person ended the last answer here. They know that it stopped. */
  interrupted: boolean
  /** Whether `/models` has any model that works on the machine. */
  lists: boolean
  /** The address of the server. */
  server: string
}

/** How the server ends what it says about a prompt that waits. */
const TAKE_BACK = / To take it back, stop the session\.$/
const ANOTHER = "Run /swarm to start another session."
/** Some AI services don't list their models, and then `/models` can't help. A Claude plan can only be signed in to
 * again on that page. Its address has a line of its own, to stay in one piece. */
const connections = (server: string, lists: boolean) =>
  `Choose one with ${lists ? "/models" : "/swarm-model"}, or add an account with /swarm-add-account.\nSign in again at ${server}/ai`

/** Whether the person has to choose another AI connection or model first. Older servers only say the last two. */
export const isDisconnected = (now: OpenSession) => Boolean(now.needsConnection || !now.aiConnectionId || now.modelGone)

/** Whether cloning again can help. Without an AI connection, the person chooses another one first. */
export const canClone = (now: OpenSession | undefined) =>
  now?.state === "notCloned" && !now.endedBecause && !isDisconnected(now)

/** Whether the page of a session lists what has its place, to stop it there. Not for a bot's, and not while its machine is
 * offline, which is what its problem says then. */
export const canMakeRoom = (now: OpenSession) => now.waits?.for === "share" && !now.offline && !now.bot

export function noteOf(now: OpenSession | undefined, around: Around): Note | undefined {
  const { works, lost, stops, refused, slow, told, interrupted, lists, server } = around
  if (lost)
    return { text: `The connection to the server was lost. Trying again. ${stops ? "Your stop hasn't arrived yet." : "Agents keep working."}` }
  if (refused) return { text: refused, needed: true }
  if (!now) return
  /** Nobody reads the same reason twice. */
  const reason = (why: string | null) => (why && !told.includes(why) ? why : "")
  /** What helps has a line of its own, so that the commands there stay in one piece. */
  const needed = (why: string, help: string): Note => ({ text: [why, help].filter(Boolean).join("\n"), needed: true })

  const { bot } = now
  if (now.endedBecause) {
    const another = bot ? `Write to the bot in ${bot.service} to begin another session there.` : ANOTHER
    return needed([reason(now.endedBecause), missed(now)?.text].filter(Boolean).join(" "), another)
  }
  if (isDisconnected(now))
    return needed(
      reason(now.stoppedBecause ?? now.problem),
      bot ? `Choose what it answers with on its page:\n${server}${pathOfBot(bot)}` : connections(server, lists),
    )
  if (now.state === "notCloned")
    return needed(
      reason(now.problem),
      "Run /swarm-clone to clone the repository again, or /swarm to start another session.",
    )
  if (works && now.problem) {
    // It goes on by itself, or else the answer ends and says why.
    const end = now.waiting.length ? "Esc twice takes your prompt back." : "Esc twice stops the agent."
    const page = canMakeRoom(now) ? `\n${server}/sessions/${now.id}` : ""
    return { text: `${now.problem.replace(TAKE_BACK, "")} ${end}${page}` }
  }
  if (now.state === "cloning") return { text: "Cloning the repository…" }
  // Such as that a machine is being set up, which can take minutes.
  if (now.state === "starting" && now.problem) return { text: now.problem }
  if (now.state === "starting" && slow) return { text: "Getting the agent and its sandbox ready…" }
  if (works) return
  const isMissing = missed(now)
  if (isMissing) return { text: [isMissing.title && `${isMissing.title}.`, isMissing.text].filter(Boolean).join(" ") }
  // Esc does nothing while no answer is open.
  const runs = now.background && `${now.background}. Run /swarm-stop to end this.`
  const parts = now.stoppedBecause
    ? [reason(now.stoppedBecause)]
    : [interrupted ? "" : now.stoppedNote, now.sandboxNote, now.endedPrograms, runs]
  const text = parts.filter(Boolean).join(" ")
  return text ? { text } : undefined
}
