import type { Local, Repository } from "./repository.ts"
import { inLine } from "./text.ts"

/** What the person should know before a remote session starts. Without an address, it starts with an empty folder. */
export function aboutStart({ address, branch }: Repository, local: Local | undefined, server: string, withoutAsking = false) {
  const isHere = Boolean(address) && local?.repository?.address === address
  const missing = isHere ? local!.missing : []
  const parts = address
    ? [
        `Repository: ${inLine(address)}\nBranch: ${inLine(branch) || "The repository's usual one"}`,
        "The agent starts with a new clone of it. Of your local files, it only gets what you add to a prompt. " +
          "A private repository only works if you connected GitHub, with /swarm-github.",
        missing.length
          ? `The agent won't get this from your computer:\n${missing.map((one) => `- ${inLine(one)}`).join("\n")}\n` +
            "This goes by what your computer last knew about the repository. Commit and push what the agent needs."
          : isHere && "Everything here is committed and pushed, going by what this computer last knew about it.",
      ]
    : [
        "The agent starts with an empty folder. Of your local files, it only gets what you add to a prompt.",
        local?.problem,
      ]
  return [
    ...parts,
    withoutAsking && "The agent works without asking, as you chose for new sessions. To change it, run /swarm-without-asking.",
    "Your sessions in this sandbox can reach each other's files and everything you signed in to there. " +
      `For code you don't trust, start a session with a new sandbox: ${server}/sessions/new`,
  ]
    .filter(Boolean)
    .join("\n\n")
}
