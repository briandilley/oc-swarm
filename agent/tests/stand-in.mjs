// Runs the stand-in for OpenAI as a program, for the server's tests. Those tell it what people
// do at OpenAI, and ask what arrived there.

import http from "node:http"

import { OpenAI } from "./openai.mjs"

const openai = await OpenAI.start()

const actions = {
  "/sign-in": ({ address, account, how }) => ({ address: openai.signIn(address, account, how) }),
  /** Sets what the stand-in should do, by name. */
  "/set": (settings) => void Object.assign(openai, settings),
  "/limit": ({ sub, how }) => void (how ? openai.limits.set(sub, how) : openai.limits.delete(sub)),
  "/release": ({ sub }) => {
    openai.waiting.get(sub)()
    openai.waiting.delete(sub)
  },
  "/seen": () => ({
    requests: openai.requests.map(({ path, sub, body }) => ({ path, sub, body })),
    waiting: [...openai.waiting.keys()].sort(),
    open: [...openai.sessions.values()].filter(({ over }) => !over).map(({ account }) => account.sub).sort(),
  }),
}

const control = http.createServer(async (request, response) => {
  let text = ""
  for await (const part of request) text += part
  try {
    const said = actions[request.url](JSON.parse(text))
    response.end(JSON.stringify(said ?? null))
  } catch (error) {
    response.writeHead(500).end(String(error))
  }
})
await new Promise((resolve) => control.listen(0, "127.0.0.1", resolve))
const at = (server) => `127.0.0.1:${server.address().port}`
console.log(JSON.stringify({ service: at(openai.server), certificate: openai.certificate, control: at(control) }))

// The test has ended, however that happened.
process.stdin.resume().on("end", () => {
  openai.close()
  process.exit()
})
