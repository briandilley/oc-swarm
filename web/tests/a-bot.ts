import { APP_TOKEN, BOT_TOKEN, type Slack } from "./slack.ts"
import type { Swarm } from "./swarm.ts"

/** Asks the server as someone in their browser. */
type Ask = (method: string, path: string, body?: object) => Promise<any>

/** Adds a bot of someone who may have one, and has it work with a model of its own. The server has to know `slack`. */
export async function addBot(swarm: Swarm, slack: Slack, owner: Ask, machine: string, model = "test-model") {
  const { id } = await owner("POST", "/bots", { name: "Fern", service: "slack" })
  const bot = `/bots/${id}`
  await owner("PUT", `${bot}/secrets`, { secrets: { app: APP_TOKEN, bot: BOT_TOKEN } })
  await slack.connected()
  // As if its owner had sent the code.
  swarm.database("UPDATE bots SET owner_account = 'U1', owner_account_name = 'Alex'")
  await owner("PATCH", bot, { machineId: machine })
  const key = { name: "Key for Fern", provider: "compatible", address: "https://model.test/v1", key: "sk-secret" }
  const connection = await owner("POST", `${bot}/ai-connections`, key)
  swarm.database("UPDATE ai_connections SET address = 'http://model.test/v1' WHERE address IS NOT NULL")
  await owner("PATCH", bot, { model: { aiConnectionId: connection.id, name: model } })
  return id as string
}
