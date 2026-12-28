// Forwards one port like our plugin does, in OpenCode's own runtime, for forwards.spec.ts.

import { Forwards } from "../../plugin/src/forward.ts"
import { Link } from "../../plugin/src/link.ts"

const [server = "", fingerprint = "", token = "", sandbox = "", port = ""] = process.argv.slice(2)
const forwards = new Forwards({
  link: new Link(() => {}),
  load: async () => ({ server, fingerprint, token, username: "riley" }),
  request: (account, ask) => ask(account),
  changed: () => {},
  tell: (title, why) => console.error(title, why),
})
const { address } = await forwards.open(sandbox, Number(port))
console.log(`forwarded to ${address}`)
