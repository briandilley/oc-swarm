// The swarm inside OpenCode's terminal interface. It only does something when asked:
// starting OpenCode reads no files and contacts no server.

import { Plugin } from "@opencode/plugin/tui"

import { Swarm } from "./swarm.ts"

export default Plugin.define({
  id: "oc-swarm",
  setup(context) {
    const swarm = new Swarm(context)
    context.keymap.layer(() => ({
      mode: "global",
      commands: [
        {
          id: "oc-swarm.open",
          title: "Open the swarm",
          description: "Your machines in the swarm",
          group: "Swarm",
          palette: true,
          slash: { name: "swarm" },
          run: swarm.open,
        },
        {
          id: "oc-swarm.sign-out",
          title: "Sign out of the swarm",
          description: "End this device's access to the swarm",
          group: "Swarm",
          palette: true,
          slash: { name: "swarm-sign-out" },
          run: swarm.signOut,
        },
      ],
    }))
    return swarm.stop
  },
})
