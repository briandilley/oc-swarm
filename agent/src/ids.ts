// The server's IDs, in the form that OpenCode expects, and back.

import { Session, Workspace } from "@opencode/sdk/effect"

const SESSION = "ses_"
const WORKSPACE_ID = "wrk_"

/** Where agents work in every sandbox, or where their folders are. */
export const WORKSPACE = "/workspace"

/** Where a project says how agents should work. */
export const AGENTS_FILE = "AGENTS.md"

/** Where a session works. */
export type Place = {
  sandbox: string
  /** Of the session, if it shares the sandbox with others. Named by the server. */
  folder: string | null
}

/** Whether a path is in this folder, or the folder itself. Doesn't look at links. */
export const isIn = (folder: string, path: string) => path === folder || path.startsWith(`${folder}/`)

export const directoryOf = ({ folder }: Pick<Place, "folder">) => (folder ? `${WORKSPACE}/${folder}` : WORKSPACE)

/** The other way around. */
export const folderOf = (directory: string) =>
  isIn(WORKSPACE, directory) && directory !== WORKSPACE ? directory.slice(WORKSPACE.length + 1) : null

export const sessionID = (id: string) => Session.ID.make(SESSION + id)
export const idOf = (sessionID: string) => sessionID.slice(SESSION.length)

/** Whether the server knows this session. Those of subagents have IDs that OpenCode chose. */
export const isOurs = (sessionID: string) => idOf(sessionID).includes("-")

/** A sandbox is a workspace to OpenCode, also if several sessions have folders in it. */
export const workspaceID = (sandbox: string) => Workspace.ID.make(WORKSPACE_ID + sandbox)
export const sandboxOf = (workspaceID: string | undefined) => workspaceID?.slice(WORKSPACE_ID.length)
