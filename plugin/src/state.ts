import type { Session } from "./server.ts"

export type Tone = "muted" | "info" | "success" | "warning" | "error"

/** Its sandbox does, and the next prompt wakes that up. */
export const sleeps = ({ state, sandboxState }: Session) =>
  state === "idle" && (sandboxState === "asleep" || sandboxState === "falling-asleep")

/** The same words as in the server's web pages. */
export function stateOf(session: Session): { label: string; tone: Tone } {
  if (session.endedBecause) return { label: "Ended", tone: "muted" }
  if (session.offline) return { label: "Offline", tone: "muted" }
  if (session.state === "notCloned") return { label: "Not cloned", tone: "error" }
  if (session.problem) return { label: "Waiting", tone: "warning" }
  if (sleeps(session)) return { label: "Asleep", tone: "muted" }
  if (session.stopping) return { label: "Stopping", tone: "muted" }
  if ((session.stoppedBecause || session.stoppedNote) && session.state === "idle") return { label: "Stopped", tone: "muted" }
  switch (session.state) {
    case "starting":
      return { label: "Starting", tone: "info" }
    case "cloning":
      return { label: "Cloning", tone: "info" }
    case "working":
      return { label: "Working", tone: "info" }
    case "asking":
      return { label: "Needs your answer", tone: "warning" }
    case "idle":
      return { label: "Ready", tone: "success" }
    default:
      // From a newer server.
      return { label: "Unknown", tone: "muted" }
  }
}
