// Where sessions of this computer's OpenCode are in line for a shared model. The part of the plugin
// in its server keeps this, and the terminal asks for the session on the screen.

/** 1 comes next, and 0 means that it has its turn. It is limited if only its owner's own limit holds
 * it back. */
export type Place = { place: number; limited: boolean }

/** What waits in each session. */
const waiting = new Map<string, Map<InLine, Place>>()

/** One request to a model, or a remote session that is shown here. */
export class InLine {
  private readonly sessions: string[]
  constructor(sessions: string[]) {
    this.sessions = sessions
  }

  at(place: number, limited: boolean) {
    for (const session of this.sessions) waiting.set(session, (waiting.get(session) ?? new Map()).set(this, { place, limited }))
  }

  over() {
    for (const session of this.sessions) {
      const all = waiting.get(session)
      all?.delete(this)
      if (all?.size === 0) waiting.delete(session)
    }
  }
}

/** Has the place 0 if the session doesn't wait, because something in it goes on. */
export const placeIn = (session: string): Place =>
  [...(waiting.get(session)?.values() ?? [])].sort((a, b) => a.place - b.place || Number(a.limited) - Number(b.limited))[0] ?? {
    place: 0,
    limited: false,
  }
