import type { Machine, NetworkKind, NetworkSettings, Sandbox } from "./api"

export const NETWORKS: Record<NetworkKind, string> = {
  normal: "Normal network",
  proxy: "Through the proxy",
}

export const DIRECTLY = "Directly on the host"

/** What is different there for whoever works in such a sandbox. */
export const ABOUT_DIRECT = `${DIRECTLY}, without a container or virtual machine. It is kept apart from others less well. Every program on that computer can connect to what yours start on localhost. Agents can use shared models, but your own programs have no address for them yet.`

/** What it means for whoever works there, in one sentence after its name. */
export function describeNetwork({ network, publicInternet, destinations }: NetworkSettings) {
  if (!network) return undefined
  if (network === "normal")
    return `${NETWORKS.normal}. Programs can reach the internet, other devices at home and services on the host.`
  const reach = publicInternet
    ? "Programs can reach the public internet."
    : destinations.length === 0
      ? "Programs can't reach anything."
      : "Programs can only reach approved sites."
  return `${NETWORKS.proxy}. ${reach}`
}

/** What `gh` needs for nearly everything, unlike `git`. */
export const GH_NEEDS = "api.github.com"

/** Whether a sandbox may connect to a site over HTTPS. The host decides that in the same way. */
export function mayReach(sandbox: Sandbox, machine: Machine, site: string) {
  const { publicInternet, destinations } = machine
  const fits = (destination: string) => {
    const [name = "", port = "443"] = destination.split(":")
    return port === "443" && (name.startsWith("*.") ? site.endsWith(name.slice(1)) : site === name)
  }
  return (sandbox.network ?? machine.network) === "normal" || publicInternet || destinations.some(fits)
}
