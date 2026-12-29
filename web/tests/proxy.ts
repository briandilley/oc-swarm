import { execFileSync } from "node:child_process"
import { randomUUID } from "node:crypto"
import { readFileSync } from "node:fs"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { freePort, type Swarm } from "./swarm"

export const PORTS = [28080, 28081, 28082, 28083, 28084, 28085, 28086, 28087]

/** What the guide tells people to use, so that it can't differ from what was tested. Only the
 * address of the server and the certificate's files are others here. */
export function fromReadme(language: string) {
  const guide = readFileSync(new URL("../../docs/guide/domain.md", import.meta.url), "utf8")
  const [, settings] = guide.split(`\n\`\`\`${language}\n`)
  if (!settings) throw new Error(`the guide has no settings for ${language}`)
  return replace(settings.split("\n```")[0]!, { "127.0.0.1:8080": "SERVER" })
}

/** Fails if something isn't there, or a test would pass without what it changes. */
export function replace(settings: string, changes: Record<string, string>) {
  for (const [from, to] of Object.entries(changes)) {
    if (!settings.includes(from)) throw new Error(`no ${from} in ${settings}`)
    settings = settings.replaceAll(from, () => to)
  }
  return settings
}

const docker = (...args: string[]) => execFileSync("docker", args, { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim()

/** A real reverse proxy in a container. Only this computer can reach it, at other ports than people
 * would use. */
export class Proxy {
  private readonly name = `swarm-test-proxy-${randomUUID()}`
  /** Where each of its ports is on this computer. */
  readonly ports = new Map<number, number>()

  static async choosePorts() {
    const proxy = new Proxy()
    for (const port of [443, ...PORTS]) proxy.ports.set(port, await freePort())
    return proxy
  }

  /** Has a browser find names at the ports that people would use. It finds nothing else. */
  rules(swarm: string, previews: string) {
    const known = [`MAP ${swarm}:443 127.0.0.1:${this.ports.get(443)}`]
    for (const port of PORTS) known.push(`MAP ${previews}:${port} 127.0.0.1:${this.ports.get(port)}`)
    return `--host-resolver-rules=${known}, MAP * ~NOTFOUND`
  }

  /** Runs it with these settings, instead of those from before. They find the certificate at
   * `/certificate.pem` and the server at `SERVER`. */
  async run(swarm: Swarm, image: string, file: string, settings: string) {
    this.stop()
    const server = `host.docker.internal:${swarm.port}`
    const folder = await mkdtemp(join(tmpdir(), "swarm-proxy-"))
    try {
      await writeFile(join(folder, "settings"), settings.replaceAll("SERVER", server))
      const published = [...this.ports].flatMap(([port, here]) => ["-p", `127.0.0.1:${here}:${port}`])
      docker("create", "--name", this.name, "--add-host", "host.docker.internal:host-gateway", ...published, image)
      docker("cp", join(folder, "settings"), `${this.name}:${file}`)
      docker("cp", swarm.certificate, `${this.name}:/certificate.pem`)
      docker("cp", `${swarm.certificate}.key`, `${this.name}:/key.pem`)
      docker("start", this.name)
    } finally {
      await rm(folder, { recursive: true })
    }
  }

  log() {
    return docker("logs", this.name)
  }

  stop() {
    execFileSync("docker", ["rm", "-fv", this.name], { stdio: "ignore" })
  }
}
