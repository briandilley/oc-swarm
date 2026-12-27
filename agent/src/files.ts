// What an agent hears about the files that its owner added to a prompt. They are in the sandbox
// already, where its tools can open them.

import { directoryOf, type Place } from "./ids"

export type PromptFile = {
  name: string
  /** From the folder of the session. */
  path: string
  bytes: number
}

/** They stay out of the text of the prompt, which is what its owner wrote. */
export const attach = ({ folder, files }: Pick<Place, "folder"> & { files: PromptFile[] | null }) =>
  (files ?? []).map(({ path, bytes }) => ({
    // OpenCode shows the agent this name, the description and what is in here.
    uri: "data:text/plain;base64,",
    name: `${directoryOf({ folder })}/${path}`,
    description: `${bytes} bytes. Its contents aren't shown here, so open it with your tools.`,
  }))
