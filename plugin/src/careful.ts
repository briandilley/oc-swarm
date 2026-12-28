/**
 * What a plugin changes in OpenCode's agents, models, tools and so on. If that throws, OpenCode drops the
 * whole plugin, also what keeps remote agents' words away from local agents. So it never does.
 * Every `transform` in this plugin's server part goes through here.
 */
export const careful =
  <Editor>(change: (editor: Editor) => void) =>
  (editor: Editor) => {
    try {
      change(editor)
    } catch (error) {
      console.error("swarm: transform", error)
    }
  }
