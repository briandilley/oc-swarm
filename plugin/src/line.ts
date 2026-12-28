// Where sessions of this computer's OpenCode are in line for a shared model. The part of the plugin
// in its server keeps this, and the terminal asks for the session on the screen.

/** What waits in each session, with its place. 0 means that it has its turn. */
const waiting = new Map<string, Map<InLine, number>>()

/** One request to a model, or a remote session that is shown here. */
export class InLine {
  private readonly sessions: string[]
  constructor(sessions: string[]) {
    this.sessions = sessions
  }

  at(place: number) {
    for (const session of this.sessions) waiting.set(session, (waiting.get(session) ?? new Map()).set(this, place))
  }

  over() {
    for (const session of this.sessions) {
      const all = waiting.get(session)
      all?.delete(this)
      if (all?.size === 0) waiting.delete(session)
    }
  }
}

/** 1 comes next, and 0 means that the session doesn't wait, because something in it goes on. */
export const placeIn = (session: string) => Math.min(...(waiting.get(session)?.values() ?? [0]))
