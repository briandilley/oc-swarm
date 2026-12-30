// How agents work: they ask before each command, or run everything by themselves. The server decides who may choose
// that, and has the texts about it. The web page uses this file too.

/** One part of what working without asking means. The server knows who has read which version. */
export type Warning = { part: string; version: number; text: string }
export type Read = Pick<Warning, "part" | "version">

/** What a part is about. A newer server may have one that isn't known here, and its text says enough. */
const ABOUT: Record<string, string> = { network: "Normal network", direct: "Directly on a host" }
export const aboutPart = ({ part }: Warning) => (Object.hasOwn(ABOUT, part) ? ABOUT[part] : undefined)

/** What someone has read once this was on their screen. */
export const asRead = (all: Warning[]): Read[] => all.map(({ part, version }) => ({ part, version }))

/** All parts as one text. */
export const wholeText = (all: Warning[]) =>
  all.map((one) => [aboutPart(one), one.text].filter(Boolean).join(": ")).join("\n\n")

export const ASKS = "It asks before each command"
export const KEEP_ASKING = "Keep asking me"
export const WITHOUT_ASKING = "Work without asking"
export const LET_IT = "Let this agent work without asking?"

/** What an agent does about commands, as a fact among others. */
export const commandsOf = (withoutAsking: boolean) => (withoutAsking ? "Runs them without asking" : "Asks first")

/**
 * Sends a choice. If the server says that the person still has to read something, `confirm` shows them that, and only
 * if they agree is it sent again. Returns nothing if they changed their mind.
 */
export async function onceRead<T extends object>(
  send: (read: Read[]) => Promise<T | { unread: Warning[] }>,
  confirm: (unread: Warning[]) => Promise<boolean>,
): Promise<T | undefined> {
  let read: Read[] = []
  for (;;) {
    const answer = await send(read)
    const unread = "unread" in answer && Array.isArray(answer.unread) ? answer.unread : []
    if (!unread.length) return answer as T
    if (!(await confirm(unread))) return
    read = asRead(unread)
  }
}
