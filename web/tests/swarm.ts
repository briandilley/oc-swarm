import { type ChildProcess, execFileSync, spawn, spawnSync } from "node:child_process"
import { createHash, randomUUID } from "node:crypto"
import { readdirSync, readFileSync } from "node:fs"
import { mkdir, mkdtemp, readFile, rm, symlink, writeFile } from "node:fs/promises"
import { createServer as createWebServer, type Server, type ServerResponse } from "node:http"
import { createServer as createSecureServer } from "node:https"
import { type AddressInfo, createServer, type Server as NetServer } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { createInterface } from "node:readline"
import { setTimeout as sleep } from "node:timers/promises"

const programs = new URL("../../target/debug/", import.meta.url).pathname
/** Has the images of virtual machines, which all tests share. Sandboxes have links to
 * them, so their host's folder is on the same disk. */
const shared = new URL("../../target/qemu-sessions/", import.meta.url).pathname
/** Stands in for Claude Code. The worker downloads it like the real one. */
const claude = readFileSync(new URL("../../agent/tests/claude.mjs", import.meta.url))
/** Whether virtual machines run the sandboxes, instead of containers. */
export const onQemu = process.env.SWARM_TEST_BACKEND === "qemu"

/** The real server and host worker. `./check` builds them and provides the database. */
export class Swarm {
  private readonly running: ChildProcess[] = []
  private folder = ""
  private host = ""
  private others: string[] = []
  private hasDocker = true
  private service?: Server
  private gitHost?: Server
  private gitHub?: Server
  /** In place of the container with GitHub's own `gh`. */
  private gh?: NetServer
  private ghFolder = ""
  /** Enters the code that someone has now, as an account at GitHub or as nobody. */
  enterCode = (_account: string | undefined) => {}
  private openai?: { control: string }
  private models?: Server
  private worker?: { child: ChildProcess; env: Record<string, string> }
  private server?: { child: ChildProcess; env: Record<string, string> }
  private databaseUrl = process.env.TEST_PAGES_DATABASE!
  /** Has the agent of a session, or of all, have worked for hours without its owner. */
  hasWorked = (hours: number, session?: string) =>
    this.database(`UPDATE session_work SET seconds = ${hours * 3600}${session ? ` WHERE session_id = '${session}'` : ""}`)
  /** Lets the AI service finish its reply. */
  finishReply = () => {}
  /** Whether the AI service is one that takes no pictures. */
  refusesPictures = false
  /** How many of the next requests the AI service can't answer. */
  failures = 0
  /** What it says then. It can't work at all with a status from 400 to 499. */
  failure = { status: 503, message: "Too busy right now" }
  /** What it calls every new session. */
  title = "Checking the kernel"
  /** The host has only half of Claude Code until this is over. */
  download = Promise.resolve()
  /** Answers the request that the Git host has let wait. */
  private answerClone: (() => void) | undefined
  /** Whether GitHub isn't answering. */
  gitHubIsDown = false
  /** Holds back its lists of repositories until this is over. */
  gitHubLists = Promise.resolve()
  /** An organization that wants people to sign in there first, if any. */
  gitHubRefusing = ""
  /** Where a stand-in for Ollama is, with a key. */
  modelServer = ""
  /** Does what its models do with a request, which only gets there with the key. */
  askModel?: (path: string, body: string, response: ServerResponse) => void
  url = ""
  port = 0
  /** Where programs find it, which don't know the names that a browser is told. */
  address = ""
  /** The certificate for names, if it has some. */
  certificate = ""
  setupLink = ""

  /** Runs the server for this computer only, or for the network with a database of its own.
   * Both have a certificate that the server makes itself, like after `./deploy/start`. With an
   * address, it also has previews. With names for both, it has a certificate from someone else, or
   * a proxy has that and the ports for previews. */
  static async start(forNetwork = false, database = forNetwork ? "network" : "", address?: string, names?: { swarm: string; previews: string; proxied?: string }) {
    if (!process.env.TEST_PAGES_DATABASE) throw new Error("run the tests with ./check, which starts PostgreSQL")
    const swarm = new Swarm()
    if (database) {
      const { pathname } = new URL(swarm.databaseUrl)
      swarm.database(`CREATE DATABASE ${pathname.slice(1)}_${database}`)
      swarm.databaseUrl += `_${database}`
    }
    if (onQemu) await mkdir(join(shared, "qemu/images"), { recursive: true })
    swarm.folder = await mkdtemp(join(onQemu ? shared : tmpdir(), "swarm-pages-"))
    const port = (swarm.port = await freePort())
    swarm.url = forNetwork ? `https://${address ?? "127.0.0.1"}:${port}` : `http://localhost:${port}`
    if (names) swarm.url = `https://${names.swarm}${names.proxied ? "" : `:${port}`}`
    const ip = !address || address === "localhost" ? "127.0.0.1" : address
    const [key, certificateKey] = [join(swarm.folder, "encryption-key"), join(swarm.folder, "certificate-key")]
    await writeFile(key, "5e".repeat(32))
    await writeFile(certificateKey, "c7".repeat(32))
    swarm.address = names ? `https://${ip}:${port}` : swarm.url
    if (names) await swarm.makeCertificate([names.swarm, names.previews], names.proxied ? "127.0.0.1" : ip)
    const env = {
      SWARM_TEST_GITHUB: await swarm.startGitHub(),
      SWARM_GITHUB_SOCKET: await swarm.startGh(),
      SWARM_TEST_MODEL_SERVERS: await swarm.startModels(),
      SWARM_TEST_SLEEP_LOOKS: "1",
      // Looks every second how long agents work.
      SWARM_TEST_LONG_WORK: "1",
      // Nobody answers there, so no test ever asks npm. The key is npm's own, because it needs one.
      SWARM_TEST_REGISTRY:
        "http://127.0.0.1:9/ MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEY6Ya7W++7aUPzvMTrezH6Ycx3c+HOKYCcNGybJZSCJq/fd7Qa8uuAKtdIkUQtQiEKERhAmE5lMMJhP8OkDOa2g==",
      DATABASE_URL: swarm.databaseUrl,
      SWARM_ENCRYPTION_KEY_FILE: key,
      SWARM_WAITING_FILES: join(swarm.folder, "waiting-files"),
      SWARM_LISTEN: `${ip}:${port}`,
      SWARM_URL: swarm.url,
      ...(address && { SWARM_PREVIEW_PORTS: "0,0,0,0" }),
      ...(names
        ? {
            SWARM_PREVIEW_NAME: names.previews,
            ...(names.proxied
              ? { SWARM_PREVIEW_PORTS: names.proxied }
              : { SWARM_TLS_CERT: swarm.certificate, SWARM_TLS_KEY: `${swarm.certificate}.key` }),
          }
        : {
            SWARM_CERTIFICATE_NAMES: `localhost,127.0.0.1${ip === "127.0.0.1" ? "" : `,${ip}`}`,
            SWARM_CERTIFICATE_KEY_FILE: certificateKey,
          }),
    }
    swarm.server = { child: swarm.run("swarm-server", [], env), env }
    try {
      swarm.setupLink = await printed(swarm.server.child, /http\S+\/setup\/\S+/)
    } catch (error) {
      // Nobody else knows of it yet, and the tests can't end while it runs.
      await swarm.stop()
      throw new Error("the server gave no setup link. It only does with an empty database, so each run needs its own", { cause: error })
    }
    return swarm
  }

  /** As from someone else, for these names and this address. */
  private async makeCertificate(names: string[], ip: string) {
    this.certificate = join(this.folder, "names.pem")
    const settings = join(this.folder, "names.cnf")
    const all = [...names.map((name) => `DNS:${name}`), `IP:${ip}`]
    await writeFile(settings, `[req]\ndistinguished_name = name\n[name]\n[more]\nbasicConstraints = critical, CA:FALSE\nsubjectAltName = ${all}\n`)
    const key = ["-newkey", "rsa:2048", "-nodes", "-keyout", `${this.certificate}.key`]
    const made = ["req", "-x509", ...key, "-subj", "/CN=names", "-config", settings, "-extensions", "more", "-out", this.certificate]
    execFileSync("openssl", made, { stdio: "ignore" })
  }

  /** Starts the server again with other settings. */
  async restart(more: Record<string, string>, meanwhile = async () => {}) {
    const { child, env } = this.server!
    const ended = new Promise((done) => child.on("exit", done))
    child.kill()
    await ended
    await meanwhile()
    this.server = { child: this.run("swarm-server", [], { ...env, ...more }), env }
    await printed(this.server.child, /database is ready/)
  }

  /** As if everything on the server came from a backup. */
  async restore() {
    await this.restart({}, async () => {
      const finishing = this.run("swarm-server", ["finish-restore", "--made", "20260102-030405"], this.server!.env)
      const status = await new Promise((done) => finishing.on("exit", done))
      if (status !== 0) throw new Error(`finish-restore failed with ${status}`)
    })
  }

  private run(program: string, args: string[], env: Record<string, string>) {
    const child = spawn(programs + program, args, { env, stdio: ["pipe", "pipe", "inherit"] })
    this.running.push(child)
    // Otherwise a test that fails only has the few words that a person gets.
    if (program === "swarm-server")
      createInterface(child.stdout!).on("line", (line) => / ERROR /.test(line) && console.error(`swarm-server: ${line}`))
    return child
  }

  /** Joins a host with a code and keeps its worker running. With the socket of a program that makes accounts,
   * it is one without Docker. */
  async joinHost(id: string, code: string, command = `swarm-worker join ${this.url}`, accounts?: string) {
    this.host = id
    this.hasDocker = !accounts
    const env: Record<string, string> = { SWARM_STATE_DIR: join(this.folder, "worker") }
    const [model, git] = [await this.startService(), await this.startGitHost()]
    const { service, certificate } = await this.startOpenAi()
    const names = [`model.test=127.0.0.1:${model}`, `git.test=127.0.0.1:${git}`]
    for (const name of ["api", "auth"]) names.push(`${name}.openai.com=${service}`)
    env.SWARM_TEST_SERVICE = names.join(",")
    env.SWARM_TEST_CERTIFICATE = certificate
    env.SWARM_TEST_CLAUDE = `http://127.0.0.1:${model}/claude ${createHash("sha256").update(claude).digest("hex")}`
    // Where to find Docker.
    for (const name of ["HOME", "DOCKER_HOST"]) if (process.env[name]) env[name] = process.env[name]
    if (accounts) Object.assign(env, { SWARM_TEST_ACCOUNTS: accounts, DOCKER_HOST: `unix://${this.folder}/no-docker` })
    // Now, so that the host has them from the start.
    if (onQemu) for (const image of ["alpine:3.20", "swarm-test-git-hosts"]) machineImage(image)
    await shareImages(env.SWARM_STATE_DIR!)
    const joining = this.run("swarm-worker", command.split(" ").slice(1), env)
    joining.stdin?.end(`${code}\n`)
    const status = await new Promise((done) => joining.on("exit", done))
    if (status !== 0) throw new Error(`swarm-worker join failed with ${status}`)
    this.worker = { child: this.run("swarm-worker", ["run"], env), env }
  }

  /** Joins one more host and keeps its worker running. Most others here are only about the first one. */
  async joinAnother(id: string, code: string) {
    this.others.push(id)
    const folder = join(this.folder, `worker-${id}`)
    const env = { ...this.worker!.env, SWARM_STATE_DIR: folder }
    await shareImages(folder)
    const joining = this.run("swarm-worker", ["join", this.url], env)
    joining.stdin?.end(`${code}\n`)
    const status = await new Promise((done) => joining.on("exit", done))
    if (status !== 0) throw new Error(`swarm-worker join failed with ${status}`)
    this.run("swarm-worker", ["run"], env)
    if (onQemu) await this.offers(id, machineImage("alpine:3.20"))
  }

  /** Lets everyone have more sandboxes than they start with. */
  readonly shares = { personSandboxes: 100, personRunning: 100 }

  /** Settings for sandboxes with the files of a container image. Returns once the host offers
   * it, because its worker only looks for new images every few seconds. */
  async sandboxes(image: string, cpuMillis = 500, memoryMb = 192) {
    if (!onQemu) return { backend: "docker", image, cpuMillis, memoryMb }
    const name = machineImage(image)
    await this.offers(this.host, name)
    return { backend: "qemu", image: name, cpuMillis, memoryMb }
  }

  /** Waits until a host offers an image for virtual machines. */
  private async offers(host: string, name: string) {
    const offer = JSON.stringify([{ name: "qemu", images: [name] }])
    const offered = `SELECT count(*) FROM hosts WHERE id = '${host}' AND backends @> '${offer}'`
    const deadline = Date.now() + 30_000
    while (this.database(offered) !== "1") {
      if (Date.now() > deadline) throw new Error(`the host doesn't offer ${name}`)
      await new Promise((wake) => setTimeout(wake, 200))
    }
  }

  /** Tells the script that sets up an image right now, which waits for this file. */
  letScriptGoOn() {
    const filters = [`label=swarm.host=${this.host}`, "label=swarm.setting-up"].flatMap((one) => ["--filter", one])
    const script = execFileSync("docker", ["ps", "-q", ...filters], { encoding: "utf8" }).trim()
    execFileSync("docker", ["exec", "-u", "0", script, "touch", "/go-on"])
  }

  /** Has the next virtual machine stand still as it starts, like on a very busy host.
   * Returns once it does. The function it returns lets it go on. */
  async holdNextVirtualMachine() {
    const known = new Set(processes().map(({ id }) => id))
    const isNew = ({ id }: Process) => !known.has(id)
    const deadline = Date.now() + 30_000
    while (Date.now() < deadline) {
      // First the process that looks after it, which would wake it up again.
      const watcher = processes().find((one) => isNew(one) && one.parent === this.worker?.child.pid && one.command.includes("run-vm"))
      if (watcher) {
        process.kill(watcher.id, "SIGSTOP")
        const held = [watcher, ...processes().filter(({ parent }) => parent === watcher.id)]
        for (const { id } of held) process.kill(id, "SIGSTOP")
        return () => {
          for (const { id } of held.reverse()) process.kill(id, "SIGCONT")
        }
      }
      await new Promise((wake) => setTimeout(wake, 5))
    }
    throw new Error("no virtual machine started")
  }

  /** Takes the host offline, as if someone pulled the plug. */
  async stopWorker() {
    const child = this.worker!.child
    const ended = new Promise((done) => child.on("exit", done))
    child.kill("SIGKILL")
    await ended
  }

  startWorker(more: Record<string, string> = {}) {
    this.worker!.child = this.run("swarm-worker", ["run"], { ...this.worker!.env, ...more })
  }

  /** An AI service that does what the prompt says. Each line is a command, one with & for the
   * background, something for another agent to do, a shared tool with its input, or a reply. Commands and replies have ⏎ where
   * they go on in another line, and ‖ between those that start at the same time. */
  private async startService() {
    this.service = createWebServer(async (request, response) => {
      if (request.url === "/claude") {
        const half = claude.length / 2
        response.setHeader("content-length", claude.length)
        response.write(claude.subarray(0, half))
        await this.download
        return void response.end(claude.subarray(half))
      }
      let body = ""
      for await (const part of request) body += part
      const { messages, tools } = JSON.parse(body)
      if (this.refusesPictures && body.includes("image_url")) {
        response.writeHead(400, { "content-type": "application/json" })
        return void response.end(JSON.stringify({ error: { message: "This model can't see" } }))
      }
      if (tools && this.failures > 0) {
        this.failures -= 1
        const { status, message } = this.failure
        response.writeHead(status, { "content-type": "application/json" })
        return void response.end(JSON.stringify({ error: { message } }))
      }
      type Message = { role: string; content: unknown }
      // Pictures that a tool returned come right after its result, as if the person had sent them.
      const isPrompt = ({ role, content }: Message, index: number, all: Message[]) =>
        role === "user" &&
        !(all[index - 1]?.role === "tool" && Array.isArray(content) && content.some((part) => part.type === "image_url"))
      const last = messages.findLastIndex(isPrompt)
      const done = messages.slice(last).filter((message: { role: string }) => message.role === "tool").length
      const { content } = messages[last]
      const text: string[] = (typeof content === "string" ? content : content[0].text).split("\n")
      // What people write to a bot is quoted, below who it was.
      const quoted = text.findLastIndex((line) => /^\[.* wrote\]$/.test(line)) + 1
      const all = quoted ? text.slice(quoted).map((line) => line.replace(/^> ?/, "")) : text
      // OpenCode writes something above what another agent should do.
      const lines = all.slice(Math.max(0, all.findIndex((line) => /^[$&@] /.test(line))))
      const whole: string = tools ? (lines[done] ?? "Nothing left") : this.title
      // What comes before an arrow is said in the same reply as the tool after it.
      const [, says, line = ""] = /^(?:(.*) → )?(.*)$/s.exec(whole)!
      const send = (delta: object, finish_reason: string | null = null) => {
        const chunk = { id: "x", created: 1, model: "test", object: "chat.completion.chunk" }
        const usage = finish_reason ? { prompt_tokens: 1000, completion_tokens: 100, total_tokens: 1100 } : undefined
        response.write(`data: ${JSON.stringify({ ...chunk, choices: [{ index: 0, delta, finish_reason }], usage })}\n\n`)
      }
      response.writeHead(200, { "content-type": "text/event-stream" })
      const shared = /^(shared_\w+|write): (.*)$/.exec(line)
      if (tools && (shared || /^[$&@] /.test(line))) {
        const rest = line.slice(2)
        const [name, input] = shared
          ? [shared[1], JSON.parse(shared[2]!)]
          : line.startsWith("$")
            ? ["shell", { command: rest.replaceAll("⏎", "\n") }]
            : line.startsWith("&")
              ? ["shell", { command: rest, background: true }]
            : ["subagent", { agent: "general", description: "Helps", prompt: rest }]
        const inputs = name === "shell" ? input.command.split(" ‖ ").map((command: string) => ({ ...input, command })) : [input]
        if (says) send({ content: says })
        for (const [index, input] of inputs.entries()) {
          const call = { name, arguments: JSON.stringify(input) }
          send({ tool_calls: [{ index, id: `call-${done + index}`, type: "function", function: call }] })
        }
        send({}, "tool_calls")
      } else {
        const [start = "", rest] = line.replaceAll("⏎", "\n").split(" ... ")
        // What is in brackets is only thought, and nothing in them is silence.
        const [, thought] = /^\((.*)\)$/.exec(rest ? start : "") ?? []
        if (thought) send({ reasoning_content: thought })
        else if (thought === undefined) send({ content: start })
        if (rest) {
          await new Promise<void>((finish) => (this.finishReply = finish))
          send({ content: ` ${rest}` })
        }
        send({}, "stop")
      }
      response.end("data: [DONE]\n\n")
    })
    await new Promise<void>((ready) => this.service?.listen(0, "127.0.0.1", ready))
    return (this.service.address() as AddressInfo).port
  }

  /** Stands in for Ollama behind something that wants a key. Returns where it listens. */
  private async startModels() {
    const cloud = { name: "big:cloud", remote_host: "https://ollama.com:443" }
    this.models = createWebServer(async (request, response) => {
      const answers: Record<string, object> = {
        "/api/version": { version: "0.40.26" },
        "/api/tags": { models: [{ name: "qwen3:30b" }, { name: "tiny:1b" }, cloud] },
        "/api/show": { capabilities: ["completion", "tools"], model_info: { "general.architecture": "qwen3", "qwen3.context_length": 262144 } },
      }
      const answer = answers[request.url!]
      const known = request.url === "/api/version" || request.headers.authorization === "Bearer model-secret"
      if (known && !answer && this.askModel) {
        let body = ""
        for await (const part of request) body += part
        return this.askModel(request.url!, body, response)
      }
      response.writeHead(!known ? 401 : answer ? 200 : 404, { "content-type": "application/json" })
      response.end(JSON.stringify(known ? (answer ?? {}) : {}))
    })
    await new Promise<void>((ready) => this.models?.listen(0, "127.0.0.1", ready))
    const at = `127.0.0.1:${(this.models.address() as AddressInfo).port}`
    this.modelServer = `http://${at}`
    return at
  }

  /** Signs in or out in someone's agent daemon with Claude Code itself, without its page. */
  async claude(owner: string, plan: string, command: string) {
    const filters = [`label=swarm.host=${this.host}`, `label=swarm.owner=${owner}`, "ancestor=node:24-alpine"]
    const list = ["ps", "-q", ...filters.flatMap((filter) => ["--filter", filter])]
    const login = this.database(`SELECT l.id FROM plan_logins l JOIN agents a ON a.id = agent_id WHERE plan_id = '${plan}' AND host_id = '${this.host}'`)
    const run = `node ~/.swarm-daemon.mjs claude-plan ${login} auth ${command}`
    for (let tries = 0; ; tries += 1) {
      try {
        const [daemon] = execFileSync("docker", list, { encoding: "utf8" }).split("\n")
        execFileSync("docker", ["exec", daemon!, "sh", "-c", run], { stdio: "ignore" })
        return
      } catch (error) {
        if (tries === 60) throw error
        await new Promise((wake) => setTimeout(wake, 1000))
      }
    }
  }

  /** Stands in for OpenAI, so that nothing here ever reaches the real one. */
  private async startOpenAi() {
    const program = new URL("../../agent/tests/stand-in.mjs", import.meta.url).pathname
    const child = spawn("node", [program], { stdio: ["pipe", "pipe", "inherit"] })
    this.running.push(child)
    const started = JSON.parse(await printed(child, /{.*}/)) as { service: string; certificate: string; control: string }
    this.openai = started
    return started
  }

  /** Has it do something, such as what a person does on its page, see `stand-in.mjs`. */
  async atOpenAi(what: string, body: object = {}) {
    const answer = await fetch(`http://${this.openai!.control}/${what}`, { method: "POST", body: JSON.stringify(body) })
    const text = await answer.text()
    if (!answer.ok) throw new Error(text)
    return JSON.parse(text)
  }

  /** Lets the Git host answer. "Cloning" is on the screen before Git asks, sometimes by seconds. */
  async finishClone() {
    for (const end = Date.now() + 60_000; !this.answerClone; await sleep(50))
      if (Date.now() > end) throw new Error("Git never asked for the repository")
    this.answerClone()
    this.answerClone = undefined
  }

  /** Has one public repository, for `git.test/shop`. Waits before each answer about it. */
  private async startGitHost() {
    const folder = join(this.folder, "shop")
    const [key, certificate] = [join(this.folder, "git-key"), join(this.folder, "git-certificate")]
    const settings = { ...process.env, GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1" }
    const git = (args: string[], input = "") => execFileSync("git", args, { env: settings, input })
    git(["init", "-q", "-b", "main", folder])
    await writeFile(join(folder, "README.md"), "# Shop\n")
    git(["-C", folder, "add", "-A"])
    const alex = ["-c", "user.name=Alex", "-c", "user.email=alex@swarm.test"]
    git(["-C", folder, ...alex, "commit", "-qm", "Open the shop"])
    const made = ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=git.test", "-keyout", key, "-out", certificate]
    execFileSync("openssl", made, { stdio: "ignore" })
    const image = new URL("../../crates/server/tests/support/git.Dockerfile", import.meta.url)
    execFileSync("docker", ["build", "-q", "-t", "swarm-test-git-hosts", "-"], { input: await readFile(image) })

    const tls = { key: await readFile(key), cert: await readFile(certificate) }
    this.gitHost = createSecureServer(tls, async (request, response) => {
      const parts: Buffer[] = []
      for await (const part of request) parts.push(part)
      const asks = request.url === "/shop/info/refs?service=git-upload-pack"
      if (asks) await new Promise<void>((finish) => (this.answerClone = finish))
      const answer = execFileSync("git", ["upload-pack", "--stateless-rpc", ...(asks ? ["--advertise-refs"] : []), folder], {
        env: settings,
        input: Buffer.concat(parts),
      })
      response.setHeader("content-type", `application/x-git-upload-pack-${asks ? "advertisement" : "result"}`)
      response.end(asks ? Buffer.concat([Buffer.from("001e# service=git-upload-pack\n0000"), answer]) : answer)
    })
    await new Promise<void>((ready) => this.gitHost?.listen(0, "127.0.0.1", ready))
    return (this.gitHost.address() as AddressInfo).port
  }

  /** Everything of GitHub that people and the server need to connect. Its own pages say as little
   * as possible, and lead back like the real ones do. */
  private async startGitHub() {
    let app = { redirect_url: "", callback_urls: [""], setup_url: "", default_permissions: {} }
    let installed = false
    let logins = 0
    this.gitHub = createWebServer(async (request, response) => {
      const url = new URL(request.url!, "http://localhost")
      const state = url.searchParams.get("state")
      let body = ""
      for await (const part of request) body += part
      const page = (title: string, to: string) => {
        response.setHeader("content-type", "text/html")
        response.end(`<!doctype html><title>${title}</title><h1>${title}</h1><a href="${to.replaceAll("&", "&amp;")}">Go on</a>`)
      }
      const json = (answer: object, status = 200) => {
        response.writeHead(status, { "content-type": "application/json" })
        response.end(JSON.stringify(answer))
      }
      const server = url.pathname.startsWith("/api/") || url.pathname === "/login/oauth/access_token"
      if (server && this.gitHubIsDown) return void json({}, 503)
      const account = /^Bearer gho_\d+_(.+)$/.exec(request.headers.authorization ?? "")?.[1]
      const login = { access_token: `ghu_${++logins}`, refresh_token: `ghr_${logins}`, expires_in: 28_800 }
      switch (`${request.method} ${url.pathname}`) {
        case "POST /settings/apps/new":
          app = JSON.parse(new URLSearchParams(body).get("manifest")!)
          return page("Create GitHub App", `/made?state=${state}`)
        case "GET /made":
          // From a page of its own.
          response.setHeader("content-type", "text/html")
          return void response.end(
            `<meta http-equiv="refresh" content="0; url=${app.redirect_url}?code=made&amp;state=${state}">You are being redirected`,
          )
        case "POST /api/app-manifests/made/conversions":
          return json({ id: 1, slug: "opencode-swarm-1", client_id: "Iv1", client_secret: "secret" }, 201)
        case "GET /login/oauth/authorize":
          return page("Authorize", `${url.searchParams.get("redirect_uri")}?code=allowed&state=${state}`)
        case "POST /login/oauth/access_token":
          return json(login)
        case "GET /apps/opencode-swarm-1/installations/new":
          installed = true
          return page("Install", `${app.setup_url}?installation_id=7&setup_action=install`)
        case "GET /api/user":
          if (account === "riley-work") return json({ id: 584, login: account, name: "Riley at work" })
          return json({ id: 583, login: "riley-example", name: "Riley Example" })
        case "GET /api/user/repos": {
          const names = account === "riley-work" ? ["greenhouse/tomatoes"] : ["riley-example/shop", "riley-example/diary"]
          await this.gitHubLists
          if (this.gitHubRefusing) response.setHeader("x-github-sso", "partial-results; organizations=21")
          const about = (full_name: string, day: number) => ({ full_name, private: true, default_branch: "main", pushed_at: `2026-12-0${9 - day}T10:00:00Z` })
          return json([...names, "greenhouse/seeds"].map(about))
        }
        case "GET /api/user/orgs":
          return json(this.gitHubRefusing ? [{ id: 21, login: this.gitHubRefusing }] : [])
        case "GET /api/repos/greenhouse/seeds/branches":
          return json(["main", "topic", "topic/watering"].map((name) => ({ name })))
        case "GET /api/repos/greenhouse/tomatoes/branches":
          return json([{ name: "main" }])
        case "GET /api/repos/riley-example/diary":
          return json({ full_name: "riley-example/diary", private: true, permissions: { push: true }, default_branch: "main" })
        case "GET /api/repos/greenhouse/seeds":
          return json({ full_name: "greenhouse/seeds", private: true, permissions: { push: true }, default_branch: "main" })
        case "GET /api/repos/greenhouse/tomatoes":
          if (account !== "riley-work") return json({}, 404)
          return json({ full_name: "greenhouse/tomatoes", private: true, permissions: { push: true }, default_branch: "main" })
        case "GET /api/user/installations": {
          const permissions = app.default_permissions
          const account = { login: "riley-example" }
          return json({ installations: installed ? [{ id: 7, account, repository_selection: "selected", permissions }] : [] })
        }
        case "GET /api/user/installations/7/repositories": {
          const repositories = ["riley-example/shop", "riley-example/diary"].map((full_name) => ({ full_name, private: true }))
          return json({ total_count: 2, repositories })
        }
        case "DELETE /api/applications/Iv1/grant":
          installed = false
          return void response.writeHead(204).end()
        default:
          return void response.writeHead(404).end()
      }
    })
    await new Promise<void>((ready) => this.gitHub?.listen(0, "127.0.0.1", ready))
    return `http://127.0.0.1:${(this.gitHub.address() as AddressInfo).port}/`
  }

  /** Speaks like the keeper in the container `github`. See `crates/github/src/lib.rs`. */
  private async startGh() {
    let logins = 0
    const login = (name: string) => ({
      name,
      token: `gho_${++logins}_${name}`,
      ends: new Date(Date.now() + 8 * 60 * 60_000).toISOString(),
      file: `ghr_${name}`,
    })
    this.gh = createServer((server) => {
      server.on("error", () => {})
      const say = (answer: object) => server.write(`${JSON.stringify(answer)}\n`)
      const last = (answer: object) => server.end(`${JSON.stringify(answer)}\n`)
      const lines = createInterface({ input: server })
      // It passes on every error of the connection. The server may be gone by the time that this answers.
      lines.on("error", () => {})
      lines.once("line", (line) => {
        const asked = JSON.parse(line)
        switch (asked.ask) {
          case "signIn":
            say({ answer: "code", code: `ABCD-${1234 + logins}` })
            this.enterCode = (account) => last(account ? { answer: "signedIn", login: login(account) } : { answer: "refused", why: "denied" })
            return
          case "renew":
            return this.gitHubIsDown
              ? last({ answer: "refused", why: "trouble" })
              : last({ answer: "renewed", login: login(asked.file.replace("ghr_", "")) })
          case "end":
            return last(this.gitHubIsDown ? { answer: "refused", why: "trouble" } : { answer: "ended" })
          case "held":
            return last({ answer: "held", all: [] })
          case "saved":
            return last({ answer: "done" })
        }
        // Everything else waits for a `gh` that never comes.
      })
    })
    // The path of a socket has to be short.
    this.ghFolder = await mkdtemp(join(tmpdir(), "swarm-gh-"))
    const socket = join(this.ghFolder, "keeper.sock")
    await new Promise<void>((ready) => this.gh?.listen(socket, ready))
    return socket
  }

  /** Leaves a sandbox on the host whose owner the server doesn't know. */
  addUnownedSandbox() {
    const labels = Object.entries({ host: this.host, sandbox: randomUUID(), owner: randomUUID(), machine: randomUUID() })
    const all = labels.map(([name, value]) => `--label=swarm.${name}=${value}`)
    // The worker deletes sandboxes that it doesn't know and that never ran. This is one until it has started.
    const worker = this.worker!.child
    worker.kill("SIGSTOP")
    try {
      execFileSync("docker", ["run", "-d", "--init", ...all, "alpine:3.20", "sh", "-c", "echo kept > file; sleep 1000"])
    } finally {
      worker.kill("SIGCONT")
    }
  }

  /** Changes something in the database that nobody can change on the pages, or reads it. */
  database(query: string) {
    const { port, pathname } = new URL(this.databaseUrl)
    const all = execFileSync("docker", ["ps", "--format", "{{.ID}} {{.Ports}}"], { encoding: "utf8" }).split("\n")
    const container = all.find((line) => line.includes(`:${port}->`))?.split(" ")[0]
    if (!container) throw new Error("PostgreSQL isn't running in Docker")
    const psql = ["psql", "-qAtU", "postgres", "-d", pathname.slice(1), "-c", query]
    return execFileSync("docker", ["exec", container, ...psql], { encoding: "utf8" }).trim()
  }

  async stop() {
    this.service?.closeAllConnections()
    this.service?.close()
    this.gitHost?.closeAllConnections()
    this.gitHost?.close()
    this.gitHub?.closeAllConnections()
    this.gitHub?.close()
    this.models?.closeAllConnections()
    this.models?.close()
    for (const child of this.running) child.kill()
    // A failed test may leave sandboxes behind.
    for (const host of [this.host, ...this.others]) await this.removeAll(host)
    // Without waiting, because the server may still be connected.
    this.gh?.close()
    await rm(this.folder, { recursive: true, force: true })
    if (this.ghFolder) await rm(this.ghFolder, { recursive: true, force: true })
  }

  /** Ends once nothing of a host is left, no matter who removed it. Its worker may still be
   * removing the same containers. */
  private async removeAll(host: string) {
    // Without a name, the filter could fit more than what this test made.
    if (!host || !this.hasDocker) return
    const network = `swarm-${host}`
    const end = Date.now() + 60_000
    for (;;) {
      const containers = ["ps", "-a", "--filter", `label=swarm.host=${host}`, "--format", "{{.ID}} {{.Names}} ({{.Status}})"]
      let left = docker(containers)
      if (left.length) {
        const ids = left.map((one) => one.slice(0, one.indexOf(" ")))
        // The last one is a kill that Docker hasn't finished after ten seconds.
        docker(["rm", "-f", ...ids], ["is already in progress", "No such container", "did not receive an exit event", NO_ANSWER])
      } else {
        // Most tests never make one. Docker 20 says that in other words.
        docker(["network", "rm", network], ["not found", "No such network", "has active endpoints"])
        left = docker(["network", "ls", "--filter", `name=^${network}$`, "--format", "network {{.Name}}"])
        if (!left.length) return
      }
      if (Date.now() > end) throw new Error(`still there after a minute: ${left.join(", ")}`)
      await sleep(100)
    }
  }
}

const NO_ANSWER = "no answer"

/** The lines that Docker prints. Fails with any problem that isn't one of the `normal` ones. Docker
 * can get stuck on one container, and then never answers about it. */
function docker(args: string[], normal: string[] = []) {
  const { error, status, stdout, stderr } = spawnSync("docker", args, { encoding: "utf8", timeout: 30_000, killSignal: "SIGKILL" })
  if (error && "code" in error && error.code === "ETIMEDOUT") {
    if (normal.includes(NO_ANSWER)) return []
    throw new Error(`docker ${args.join(" ")}: ${NO_ANSWER}`)
  }
  if (error) throw error
  // Some versions add a line that only repeats that something went wrong.
  const problems = stderr.split("\n").filter((line) => /error/i.test(line))
  const known = problems.length > 0 && problems.every((line) => normal.some((one) => line.includes(one)))
  if (status !== 0 && !known) throw new Error(`docker ${args.join(" ")}: ${stderr}`)
  return stdout.split("\n").filter(Boolean)
}

/** Gives a worker the images that all tests share. It looks for them in its own folder. */
async function shareImages(worker: string) {
  if (!onQemu) return
  await mkdir(join(worker, "qemu"), { recursive: true })
  await symlink(join(shared, "qemu/images"), join(worker, "qemu/images"))
}

/** The name of an image for virtual machines with the same files as one for containers. */
function machineImage(image: string) {
  const script = new URL("../../crates/server/tests/support/machine-image.sh", import.meta.url).pathname
  return execFileSync(script, [image], { encoding: "utf8" }).trim()
}

type Process = { id: number; parent: number; command: string }

/** What runs on this computer, which has to have Linux. */
function processes(): Process[] {
  return readdirSync("/proc").flatMap((name) => {
    if (!/^\d+$/.test(name)) return []
    try {
      const status = readFileSync(`/proc/${name}/status`, "utf8")
      const command = readFileSync(`/proc/${name}/cmdline`, "utf8").replaceAll("\0", " ")
      return [{ id: Number(name), parent: Number(/^PPid:\t(\d+)/m.exec(status)?.[1]), command }]
    } catch {
      // It has just ended.
      return []
    }
  })
}

/** Below those that systems give to outgoing connections. Otherwise, one of them often takes it
 * before the program that it is for. Above 10080, which browsers and Node refuse to connect to. */
export async function freePort() {
  for (;;) {
    const port = 10_081 + Math.floor(Math.random() * 17_900)
    const isFree = await new Promise<boolean>((found) => {
      const server = createServer()
      server.once("error", () => found(false))
      server.listen(port, "127.0.0.1", () => server.close(() => found(true)))
    })
    if (isFree) return port
  }
}

/** Waits for a program to print something, and returns the part that matched. */
export function printed(child: ChildProcess, pattern: RegExp) {
  return new Promise<string>((found, failed) => {
    let output = ""
    const tooLong = setTimeout(() => failed(new Error(`didn't print ${pattern} in a minute, only:\n${output}`)), 60_000)
    child.stdout?.on("data", (data) => {
      output += data
      const match = pattern.exec(output)
      if (!match) return
      clearTimeout(tooLong)
      found(match[0])
    })
    child.on("exit", () => {
      clearTimeout(tooLong)
      failed(new Error(`stopped after printing:\n${output}`))
    })
  })
}
