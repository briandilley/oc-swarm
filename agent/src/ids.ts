// The server's IDs, in the form that OpenCode expects, and back.

import { Session, Workspace } from "@opencode/sdk/effect"

const SESSION = "ses_"
const WORKSPACE_ID = "wrk_"

/** Where agents work in every sandbox. */
export const WORKSPACE = "/workspace"

export const sessionID = (id: string) => Session.ID.make(SESSION + id)
export const idOf = (sessionID: string) => sessionID.slice(SESSION.length)

/** Whether the server knows this session. Those of subagents have IDs that OpenCode chose. */
export const isOurs = (sessionID: string) => idOf(sessionID).includes("-")

/** Each session has a sandbox of its own, which is a workspace to OpenCode. */
export const workspaceID = (sandbox: string) => Workspace.ID.make(WORKSPACE_ID + sandbox)
export const sandboxOf = (workspaceID: string | undefined) => workspaceID?.slice(WORKSPACE_ID.length)
