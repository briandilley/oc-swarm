// OpenCode loads this instead of a package if it doesn't ask our plugin for the model any more.

export const createSwarm = () => ({
  languageModel() {
    throw new Error(
      "This version of OpenCode can't reach remote agents. They go on working. Open the swarm's web page, or update the swarm's plugin.",
    )
  },
})
