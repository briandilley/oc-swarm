// Records what a stock OpenCode shows with our plugin, for the pictures in `docs/pictures`. `./plugin/pictures/run` starts
// it, and `draw.ts` makes the pictures. Server, worker, sandboxes, OpenCode and plugin are the real ones, as in the
// tests. Only the AI services aren't: `ai.ts` stands in for all of them, and says what is in `stories.ts`.

import pty from "@lydell/node-pty"
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { createServer as createWebServer, type Server } from "node:http"
import { createServer as createSecureServer } from "node:https"
import type { AddressInfo } from "node:net"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"
import { setTimeout as sleep } from "node:timers/promises"

import { addBot } from "../../web/tests/a-bot.ts"
import { Slack } from "../../web/tests/slack.ts"
import { Swarm } from "../../web/tests/swarm.ts"
import { agentOf } from "../src/native-session.ts"
import { type Access, aiConnections, machines, progress, start } from "../src/server.ts"
import { Computer, Terminal } from "../tests/terminal.ts"
import { Ai, type Story } from "./ai.ts"
import { COLUMNS, RECORDINGS, type Recording, ROWS } from "./recording.ts"
import { REPOSITORY, STORIES } from "./stories.ts"

const opencode = new URL("../node_modules/.bin/opencode", import.meta.url).pathname
const PASSWORD = "correct horse battery"
const [TOWER, VMS] = ["Linux tower", "Test VMs"] as const
const SHARED = "Shared local models"
const QWEN = "Qwen3 Coder 30B"
const MODELS = [
  [QWEN, "qwen3-coder:30b", 131_072],
  ["gpt-oss 120B", "gpt-oss:120b", 131_072],
  ["Devstral Small 24B", "devstral:24b", 131_072],
] as const
/** A model with a price, which is in dollars for a million tokens. */
const PAID = { model: "claude-sonnet-5-6", input: 2, output: 10 }
/** With Node and Git, for the tests of the greenhouse. The Git host below made its certificate itself. */
const IMAGE = "swarm-pictures"
const DOCKERFILE = `FROM alpine:3.22
RUN apk add --no-cache nodejs npm git && git config --system http.${new URL(REPOSITORY).origin}/.sslVerify false
`

const ai = new Ai(Object.values(STORIES))
const folder = await mkdtemp(join(tmpdir(), "swarm-pictures-"))
const servers: Server[] = []
const computers: Computer[] = []
let swarm: Swarm
const slack = await Slack.start()
/** Nothing until it runs. */
let stopSwarm = async () => {}
const git = (at: string, ...args: string[]) => {
  const riley = ["-c", "user.name=Riley", "-c", "user.email=riley@swarm.test", "-c", "init.defaultBranch=main"]
  return execFileSync("git", [...riley, "-C", at, ...args])
}
const port = (server: Server) =>
  new Promise<number>((ready) => server.listen(0, "127.0.0.1", () => ready((server.address() as AddressInfo).port)))

async function until<T>(what: string, look: () => Promise<T | undefined | false> | T | undefined | false): Promise<T> {
  for (const end = Date.now() + 120_000; ; await sleep(200)) {
    const found = await look()
    if (found) return found
    if (Date.now() > end) throw new Error(`never: ${what}`)
  }
}

function browser() {
  let cookie = ""
  return async (method: string, path: string, body?: object) => {
    const response = await fetch(`${swarm.url}/api${path}`, {
      method,
      headers: { cookie, "content-type": "application/json", "sec-fetch-site": "same-origin" },
      body: body && JSON.stringify(body),
    })
    const text = await response.text()
    assert.ok(response.ok, `${method} ${path}: ${response.status} ${text}`)
    cookie = response.headers.get("set-cookie")?.split(";")[0] ?? cookie
    return text && JSON.parse(text)
  }
}
const [alex, riley] = [browser(), browser()]

/** Has Riley's repository, as if it had been pushed there. */
async function startGitHost(repository: string) {
  await cp(new URL("greenhouse", import.meta.url), repository, { recursive: true })
  git(repository, "init", "-q")
  git(repository, "add", "-A")
  git(repository, "commit", "-qm", "Collect readings and show them")
  const [key, cert] = [join(folder, "key"), join(folder, "certificate")]
  const made = ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=git", "-keyout", key, "-out", cert]
  execFileSync("openssl", made, { stdio: "ignore" })
  const server = createSecureServer({ key: await readFile(key), cert: await readFile(cert) }, async (request, response) => {
    const parts: Buffer[] = []
    for await (const part of request) parts.push(part)
    const asks = request.method === "GET"
    const answer = execFileSync("git", ["upload-pack", "--stateless-rpc", ...(asks ? ["--advertise-refs"] : []), repository], {
      input: Buffer.concat(parts),
    })
    response.setHeader("content-type", `application/x-git-upload-pack-${asks ? "advertisement" : "result"}`)
    response.end(asks ? Buffer.concat([Buffer.from("001e# service=git-upload-pack\n0000"), answer]) : answer)
  })
  servers.push(server)
  return port(server)
}

/** Riley's laptop, with a clone of the greenhouse and signed in to the swarm. */
async function laptop(repository: string, localAi: number) {
  const computer = await Computer.start({ COLORTERM: "truecolor" })
  computers.push(computer)
  const clone = join(computer.home, "greenhouse")
  await cp(repository, clone, { recursive: true })
  git(clone, "remote", "add", "origin", REPOSITORY)
  git(clone, "update-ref", "refs/remotes/origin/main", "HEAD")
  git(clone, "branch", "-q", "--set-upstream-to=origin/main")
  const provider = (name: string, models: Record<string, string>) => ({
    name,
    package: "@opencode/ai/providers/openai-compatible",
    settings: { baseURL: `http://127.0.0.1:${localAi}/v1`, apiKey: "none" },
    models: Object.fromEntries(Object.entries(models).map(([id, name]) => [id, { name }])),
  })
  await computer.configure({
    model: "router/kimi-k2",
    // Names of their own, so that OpenCode adds no other models.
    providers: {
      claude: provider("Anthropic", { opus: "Claude Opus", sonnet: "Claude Sonnet" }),
      router: provider("OpenRouter", { "kimi-k2": "Kimi K2", "glm-4.6": "GLM 4.6" }),
    },
    permissions: [{ action: "*", resource: "*", effect: "allow" }],
  })
  await writeFile(join(computer.home, ".config/opencode/cli.json"), JSON.stringify({ attention: { notifications: false } }))
  const started = await start({ server: swarm.url }, "laptop")
  await riley("POST", "/device-requests/answer", { code: started.code, approve: true, page: 12 })
  const answer = await progress({ server: swarm.url }, started.secret)
  assert.ok(answer.state === "approved")
  await mkdir(dirname(computer.account), { recursive: true, mode: 0o700 })
  await writeFile(computer.account, JSON.stringify({ server: swarm.url, username: "riley", token: answer.token }), { mode: 0o600 })
  return { computer, access: { server: swarm.url, token: answer.token } as Access }
}

/** OpenCode in a terminal, and everything that it draws there. */
class Scene {
  readonly terminal: Terminal
  private readonly recording: Recording = { data: [], stills: {} }
  private readonly name: string
  private readonly began = Date.now()
  private readonly program

  constructor(name: string, computer: Computer) {
    this.name = name
    this.program = pty.spawn(opencode, [], {
      cwd: join(computer.home, "greenhouse"),
      env: computer["env"],
      name: "xterm-256color",
      cols: COLUMNS,
      rows: ROWS,
    })
    this.terminal = new Terminal(this.program)
    this.terminal.resize(COLUMNS, ROWS)
    computer["open"].push(this.terminal)
    this.program.onData((data) => this.recording.data.push([Date.now() - this.began, data]))
  }

  async ready() {
    const [found] = await this.terminal.shows(/What's new in|Build · Kimi K2/)
    if (found.startsWith("What's")) {
      await this.terminal.enter()
      await this.terminal.hides("What's new in")
    }
    await this.terminal.shows("ctrl+p commands")
    // The plugin is there a moment later.
    await sleep(3_000)
  }

  /** Remembers this moment for a picture, or as the start or end of a film. */
  async take(still: string) {
    await sleep(700)
    this.recording.stills[still] = this.recording.data.length
    console.log(`== ${still}\n${this.terminal.text()}`)
  }

  /** Types as fast as someone who knows what they want. */
  async types(text: string) {
    for (const letter of text) {
      this.program.write(letter)
      await sleep(45)
    }
    await sleep(500)
  }

  async save() {
    await mkdir(RECORDINGS, { recursive: true })
    await writeFile(join(RECORDINGS, `${this.name}.json`), JSON.stringify(this.recording))
  }
}

/** `localAi` is where Riley's paid model answers. */
async function setUp(localAi: number) {
  execFileSync("docker", ["build", "-q", "-t", IMAGE, "-"], { input: DOCKERFILE })
  swarm = await Swarm.start(false, "pictures")
  stopSwarm = () => swarm.stop()
  swarm.askModel = (_path, body, response) => void ai.answer(body, response)
  await alex("POST", new URL(swarm.setupLink).pathname, { username: "alex", password: PASSWORD })
  // Now, because the first start prints the link for that.
  await swarm.restart({ SWARM_TEST_SLACK: slack.address })
  const { id: person } = await alex("POST", "/people", { username: "riley" })
  await alex("PATCH", `/people/${person}`, { mayHaveBots: true })
  const { link } = await alex("POST", `/people/${person}/link`)
  await riley("POST", new URL(link).pathname, { username: "", password: PASSWORD })

  const { id: host } = await alex("POST", "/hosts", { name: "Tower" })
  for (const name of [TOWER, VMS]) await alex("POST", `/hosts/${host}/machines`, { name, system: "linux" })
  await swarm.joinHost(host, (await alex("POST", `/hosts/${host}/code`)).code)
  const repository = join(folder, "greenhouse")
  const at = new URL(REPOSITORY).hostname
  swarm["worker"]!.env.SWARM_TEST_SERVICE += `,${at}=127.0.0.1:${await startGitHost(repository)},ai.test=127.0.0.1:${localAi}`
  await swarm.stopWorker()
  swarm.startWorker()
  await until("the host", async () => (await alex("GET", `/hosts/${host}`)).online)
  const ids: Record<string, string> = {}
  for (const { id, name } of (await alex("GET", `/hosts/${host}`)).machines as { id: string; name: string }[]) {
    ids[name] = id
    await alex("PUT", `/hosts/${host}/machines/${id}/access/person-${person}`)
    await alex("PATCH", `/hosts/${host}/machines/${id}`, {
      sandboxes: await swarm.sandboxes(IMAGE, 2_000, 512),
      network: { network: "proxy", publicInternet: false, destinations: [at] },
      shares: swarm.shares,
    })
    await riley("POST", `/machines/${id}/set-up`)
  }

  const server = { name: "Tower", address: swarm.modelServer, key: "model-secret", mostRequests: 8, hostId: null }
  const tower = `/model-servers/${(await alex("POST", "/model-servers", server)).id}`
  for (const [name, model, context] of MODELS) {
    const about = { name, model, protocol: "chat-completions", context, longestAnswer: 16_384, mostRequests: null }
    await alex("POST", `${tower}/models`, { ...about, tools: true, pictures: false, everyone: true })
  }

  // Riley's own ones, of other companies.
  const { id: claude } = await riley("POST", "/claude-plans", { machineId: ids[TOWER], name: "Claude Max" })
  await swarm.claude(person, claude, "login")
  await until("Claude", async () => (await riley("GET", "/claude-plans"))[0].signedIn)
  const { id: chatgpt } = await riley("POST", "/chatgpt-plans", { machineId: ids[TOWER], name: "ChatGPT" })
  await until("ChatGPT", async () => (await riley("GET", "/chatgpt-plans"))[0].canSignIn)
  const { address } = await riley("POST", `/chatgpt-plans/${chatgpt}/link`, {})
  const agreed = await swarm.atOpenAi("sign-in", { address, account: { sub: "riley", email: "riley@example.com" } })
  await riley("POST", `/chatgpt-plans/${chatgpt}/finish`, { address: agreed.address })
  await until("a signed-in ChatGPT", async () => (await riley("GET", "/chatgpt-plans"))[0].signedIn)
  await riley("POST", "/ai-connections", { name: "Work key", provider: "compatible", address: "https://model.test/v1", key: "sk-secret" })
  swarm.database("UPDATE ai_connections SET address = 'http://model.test/v1' WHERE address IS NOT NULL")
  return { repository, ids }
}

try {
  const local = createWebServer(async (request, response) => {
    let body = ""
    for await (const part of request) body += part
    await ai.answer(body, response)
  })
  servers.push(local)
  const localAi = await port(local)
  const { repository, ids } = await setUp(localAi)
  const { computer: first, access } = await laptop(repository, localAi)
  const shared = (await aiConnections(access)).find(({ name }) => name === SHARED)!
  const all = (await alex("GET", "/model-servers"))[0].models as { id: string; name: string }[]
  const modelId = (name: string) => all.find((one) => one.name === name)!.id
  assert.equal((await machines(access)).length, 2)

  /** Has an agent work before Riley opens OpenCode, and waits until it is that far. */
  const works = async (story: Story, on: string, model: string, state: string, connection = shared.id) => {
    const wants = { machineId: ids[on], aiConnectionId: connection, model: connection === shared.id ? modelId(model) : model, text: story.prompt }
    const { id } = await riley("POST", "/sessions", { ...wants, repository: REPOSITORY, branch: "main" })
    let now: { state: string; title: string } | undefined
    await until(`${story.title}: ${state}`, async () => {
      now = await riley("GET", `/sessions/${id}`)
      return now!.state === state && now!.title === story.title
    }).catch((error: Error) => {
      throw new Error(`${error.message}, but ${JSON.stringify(now)}`)
    })
    return id as string
  }
  await works(STORIES.SENSORS, TOWER, QWEN, "idle")
  await works(STORIES.CHARTS, VMS, "gpt-oss 120B", "working")

  // This one Riley started in OpenCode, which is as if they had chosen the machine in /swarm and then named it.
  first.run("service", "start")
  const url = first.run("service", "status").match(/http:\/\/\S+/)![0]
  const login = Buffer.from(`opencode:${first.run("service", "get", "password").trim()}`).toString("base64")
  const api = async (path: string, body: object) => {
    const headers = { authorization: `Basic ${login}`, "content-type": "application/json" }
    const response = await fetch(`${url}/api${path}`, { method: "POST", headers, body: JSON.stringify(body) })
    const text = await response.text()
    assert.ok(response.ok, `${path}: ${response.status} ${text}`)
    return text && JSON.parse(text)
  }
  const directory = join(dirname(first.account), "sessions", agentOf(TOWER))
  await mkdir(directory, { recursive: true })
  /** Has OpenCode offer a model on the machine, as /swarm does for the one that someone typed there. */
  const offer = (model: string) => api(`/rpc/oc-swarm/offer?location[directory]=${encodeURIComponent(directory)}`, { input: { model } })
  const qwen = `${shared.id}/${modelId(QWEN)}`
  await until("the plugin in OpenCode", () => offer(qwen).then(() => true, () => false))
  const { data: opened } = await api("/session", {
    location: { directory },
    agent: agentOf(TOWER),
    model: { providerID: "swarm", id: qwen },
    title: STORIES.FLAKY.title,
    metadata: { swarm: { machine: ids[TOWER], address: REPOSITORY, branch: "main" } },
  })
  await api(`/session/${opened.id}/prompt`, { text: STORIES.FLAKY.prompt })
  const flaky = await until("the question", async () => {
    const all = (await riley("GET", "/sessions")) as { id: string; title: string; state: string }[]
    return all.find(({ title, state }) => title === STORIES.FLAKY.title && state === "asking")?.id
  })

  // Local work, with the remote agents beside it.
  const scene = new Scene("day", first)
  const { terminal } = scene
  await scene.ready()
  await scene.types(STORIES.FROST.prompt)
  await terminal.enter()
  await terminal.shows("Everything else looks as before.")
  await terminal.shows("A remote agent needs your answer")
  await terminal.shows(STORIES.FROST.title)
  await scene.take("opencode-notice")
  await terminal.command("/swarm-list")
  await terminal.shows(/Remote sessions .*Needs your answer/)
  await scene.take("opencode-list")
  await terminal.escape()
  await terminal.hides("Remote sessions")
  await terminal.command("/swarm")
  await terminal.shows(/Needs you .*Write a guide/)
  await scene.take("opencode-swarm")
  await terminal.type(STORIES.FLAKY.title)
  await terminal.enter()
  await terminal.shows("Allow once")
  await scene.take("opencode-session")
  await terminal.answer("\r")
  await terminal.shows("the dashboard works as before.")

  // As if Riley had used this model with their key before.
  const work = (await aiConnections(access)).find(({ name }) => name === "Work key")!
  await offer(`${work.id}/mistral-large-latest`)
  await terminal.command("/models")
  await terminal.shows("Search models")
  await scene.take("opencode-models")
  await scene.save()
  await first.closeAll()

  // The whole way once, on a laptop without any sessions yet.
  await riley("DELETE", `/sessions/${flaky}`)
  const { computer: second } = await laptop(repository, localAi)
  const film = new Scene("flow", second)
  await film.ready()
  ai.pace = 30
  await film.take("start")
  await film.types("/swarm")
  await film.terminal.enter()
  await film.terminal.shows("New session on")
  await sleep(1_200)
  await film.types(TOWER)
  await film.terminal.enter()
  await film.terminal.shows("Which AI connection should it use?")
  await sleep(1_000)
  await film.types("Shared")
  await film.terminal.enter()
  await film.terminal.shows(`Model for ${SHARED}`)
  await film.terminal.shows(QWEN)
  await sleep(800)
  await film.types("Qwen")
  await film.terminal.enter()
  await film.terminal.shows("starts with a new clone")
  await sleep(1_800)
  await film.terminal.enter()
  await film.terminal.shows(/Linux tower · Qwen3/i)
  await sleep(800)
  await film.types(STORIES.FLAKY.prompt)
  await film.terminal.enter()
  await film.terminal.shows("Allow once")
  await sleep(2_500)
  await film.terminal.enter()
  await film.terminal.shows("the dashboard works as before.")
  await film.take("end")
  await film.save()
  await second.closeAll()

  // A plan for two agents.
  const plan = new Scene("plan", first)
  await plan.ready()
  await plan.types(STORIES.PLAN.prompt)
  await plan.terminal.enter()
  await plan.terminal.shows("Permission required")
  await sleep(1_000)
  await plan.terminal.enter()
  await plan.terminal.shows("I'll sum up what they did.")
  await plan.terminal.command("/swarm-plan")
  await plan.terminal.shows("Waits for you")
  await sleep(600)
  await plan.terminal.end()
  await plan.terminal.shows("This is the end")
  await sleep(600)
  await plan.terminal.type("a")
  await plan.terminal.shows("● Running")
  await until("both agents", async () => {
    const [{ tasks }] = await riley("GET", "/delegations")
    return tasks[0].session?.state === "working" && tasks[1].session?.state === "asking"
  })
  await plan.terminal.escape()
  // Until the chat knows of the approval too, the command opens the page again.
  // The agent has named the command too, so that alone says nothing.
  await plan.terminal.shows(/2 agents: .*\/swarm-plan/)
  await plan.terminal.command("/swarm-plan")
  // The panel looks at the plan every few seconds, and the page before it can be a moment ahead.
  await plan.terminal.shows(/● Working · Linux tower .*● Needs your answer · Test VMs .*enter open/)
  await plan.terminal.shows("A remote agent needs your answer")
  await plan.take("opencode-plan")
  await plan.save()
  await first.closeAll()

  // What a session used. Only the big services have known prices, and nothing here may ever reach those. So this one is at
  // an address of its own, and its cost is entered as the server would have saved it for a key at Anthropic.
  const { id: paid } = await riley("POST", "/ai-connections", { name: "Paid key", provider: "compatible", address: "https://ai.test/v1", key: "sk-secret" })
  swarm!.database(`UPDATE ai_connections SET address = 'http://ai.test/v1' WHERE id = '${paid}'`)
  const costly = await works(STORIES.EMPTY, TOWER, PAID.model, "idle", paid)
  // Each reply counts, and so does the title.
  const answers = `SELECT coalesce(sum(answers), 0) FROM usage WHERE session_id = '${costly}'`
  await until("all that it used", () => Number(swarm.database(answers)) > STORIES.EMPTY.replies.length)
  swarm!.database(`UPDATE usage SET provider = 'anthropic', unpriced = false, cost = (input * ${PAID.input} + output * ${PAID.output}) / 1e6
    WHERE session_id = '${costly}'`)
  const usage = new Scene("usage", first)
  await usage.ready()
  await usage.terminal.command("/swarm")
  await usage.terminal.shows(STORIES.EMPTY.title)
  await usage.terminal.type(STORIES.EMPTY.title)
  await usage.terminal.enter()
  await usage.terminal.shows("the sensors have power.")
  await usage.terminal.command("/swarm-details")
  await usage.terminal.shows(/Used so far: \S+ tokens, an estimated \$/)
  await usage.take("opencode-usage")
  await usage.save()
  await first.closeAll()

  // A thread of Riley's bot.
  await addBot(swarm!, slack, riley, ids[TOWER]!, QWEN)
  swarm!.database("UPDATE ai_connections SET address = 'http://ai.test/v1' WHERE name = 'Key for Fern'")
  const thread = slack.write("U1", `<@UBOT> ${STORIES.THREAD.prompt}`, { channel: "C1" })
  await until("the answer in the thread", () => slack.in(thread).some((text) => text.includes("Check these from below first")))
  const bot = new Scene("bot", first)
  await bot.ready()
  await bot.terminal.command("/swarm")
  await bot.terminal.shows("Remote sessions")
  await bot.terminal.type("Fern")
  await bot.terminal.shows(`Fern: ${STORIES.THREAD.title}`)
  await bot.terminal.enter()
  await bot.terminal.shows("until the light blinks")
  await bot.terminal.shows("Everyone in the Slack thread reads what you write here.")
  await bot.take("opencode-bot")
  await bot.save()
  await first.closeAll()

  // Everything that Riley's accounts at GitHub reach.
  for (const account of ["riley-example", "riley-work"]) {
    await riley("POST", "/git-connections/new", {})
    swarm!.enterCode(account)
    const { id } = await until(account, async () => {
      const now = await riley("GET", "/git-connections/new")
      return now.state === "connected" && now
    })
    await riley("PATCH", `/git-connections/${id}`, { confirmed: true, personal: true })
  }
  const list = new Scene("repositories", first)
  await list.ready()
  await list.terminal.command("/swarm")
  await list.terminal.shows("New session on")
  await list.terminal.command(TOWER)
  await list.terminal.shows("Which AI connection should it use?")
  await list.terminal.command("Shared")
  await list.terminal.shows(`Model for ${SHARED}`)
  await list.terminal.command("Qwen")
  await list.terminal.shows("starts with a new clone")
  await list.terminal.type("\x1b[D")
  await list.terminal.enter()
  await list.terminal.shows("greenhouse/seeds")
  await list.take("opencode-repositories")
  await list.save()
  await first.closeAll()
  assert.deepEqual(ai.unknown, [])
} finally {
  if (ai.unknown.length) console.error("The AI didn't know:", ai.unknown)
  for (const computer of computers) await computer.stop().catch(console.error)
  await stopSwarm()
  await slack.stop()
  for (const server of servers) {
    server.closeAllConnections()
    server.close()
  }
  await rm(folder, { recursive: true, force: true })
}
