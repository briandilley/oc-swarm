// The sessions of a person's bots. Others read along there, in a thread of a service such as Slack.

import { inLine, titleOf } from "./text.ts"

/** Whose session it is, and where people read it. */
export type OfBot = {
  id: string
  name: string
  /** As people call it, such as Slack. */
  service: string
  /** Whether it is a direct message. Otherwise everyone in the channel reads along. */
  direct: boolean
}

/** Has to be on the screen before the person writes anything there. */
export const whoReads = ({ service, direct }: OfBot) =>
  direct
    ? `Whoever is in this direct message in ${service} reads what you write here.`
    : `Everyone in the ${service} thread reads what you write here.`

/** What a person's list calls one, which can also have their own. */
export const titleWithBot = (session: { title: string; bot?: OfBot }) =>
  session.bot ? `${inLine(session.bot.name)}: ${titleOf(session)}` : titleOf(session)

/** Its page on the web. */
export const pathOfBot = ({ id }: OfBot) => `/bots/${encodeURIComponent(id)}`

/** The same words as the server's, for files that shouldn't even get there. */
export const NO_FILES = "The thread couldn't see these files. Send them there instead."
/** What only the page of a bot changes, for all of its sessions. */
export const ON_ITS_PAGE = "This is the same for all sessions of a bot, and you choose it on its page."
