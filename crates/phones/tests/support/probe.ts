// Someone who controls all of an OpenCode in the container. It does whatever the test says, with everything
// that this process may do.
import { createRequire } from "node:module"

const unix = process.env.SWARM_PHONES_SOCKET
const Code = Object.getPrototypeOf(async () => {}).constructor
const ask = (method: string, body?: string) => fetch("http://swarm/probe", { method, body, unix } as RequestInit)

export default {
  id: "probe",
  async setup(context: { location: { directory: string } }) {
    if (!context.location.directory.endsWith("/start")) return
    void (async () => {
      for (;;) {
        const code = await ask("GET").then((answer) => answer.text(), () => "")
        if (!code) {
          await new Promise((done) => setTimeout(done, 50))
          continue
        }
        const said = await new Code("require", code)(createRequire("/swarm/probe/")).then(String, (error: any) => `error ${error.code ?? error.message}`)
        await ask("POST", said)
      }
    })()
  },
}
