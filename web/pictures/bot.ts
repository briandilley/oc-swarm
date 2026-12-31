import type { Bot } from "../src/api"
import { id, riley, status } from "./data.ts"

export const BOT = id(301)
const [MACHINE, KEY] = [id(302), id(303)]
const NOBODY = { mayAllow: false, mayMerge: false, dailyTokens: null, ownRepositories: false, repositories: [], tokens: null }

const bot: Bot = {
  id: BOT,
  name: "Fern",
  instructions: "You help the greenhouse team with their web shop. Answer briefly.",
  service: "slack",
  serviceName: "Slack",
  homeName: "Greenhouse team",
  hasSecrets: true,
  secretFields: [],
  setup: null,
  ownerAccount: "U1",
  ownerAccountName: "riley",
  claim: null,
  machineId: MACHINE,
  machineProblem: null,
  machines: [{ id: MACHINE, name: "Linux tower", problem: null }],
  aiConnectionId: KEY,
  model: "mistralai/devstral-medium",
  commands: "never",
  allowedCommands: [],
  dailyTokens: 5_000_000,
  tokens: 1_240_000,
  guests: [
    { ...NOBODY, kind: "person", id: "U2", name: "alex", mayAllow: true, mayMerge: true },
    { ...NOBODY, kind: "channel", id: "C1", name: "web-shop", tokens: 860_000, dailyTokens: 2_000_000 },
  ],
  github: {
    name: "fern-3f2a1c",
    owner: "greenhouse-team",
    isOrganization: true,
    hasKey: true,
    person: "riley-example",
    chooseAt: "https://github.com",
    deleteAt: "https://github.com",
  },
  code: "merge",
  repositories: [{ id: 1, name: "greenhouse-team/shop", private: true }],
  connected: true,
  problem: null,
  link: null,
  hint: null,
  trouble: null,
  turnedOff: null,
}

const signedIn = status("riley", false)

/** Riley, who has a bot. */
export const answers: Record<string, unknown> = {
  ...riley,
  "GET /status": { ...signedIn, user: { ...signedIn.user, bots: true } },
  [`GET /bots/${BOT}`]: bot,
  // Below the end of the picture.
  [`GET /bots/${BOT}/ai-connections`]: { own: [], shared: null, notForBot: [] },
  [`GET /bots/${BOT}/claude-plans`]: [],
  [`GET /bots/${BOT}/chatgpt-plans`]: [],
  [`GET /bots/${BOT}/github/repositories`]: {
    repositories: [...bot.repositories, { id: 2, name: "greenhouse-team/warehouse", private: true }],
    more: 0,
  },
}
