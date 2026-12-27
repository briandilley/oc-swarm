import type { NetworkKind, NetworkSettings } from "./api"

export const NETWORKS: Record<NetworkKind, string> = {
  normal: "Normal network",
  proxy: "Through the proxy",
}

/** What it means for whoever works there, in one sentence after its name. */
export function describeNetwork({ network, publicInternet, destinations }: NetworkSettings) {
  if (!network) return undefined
  if (network === "normal")
    return `${NETWORKS.normal}. Programs can reach the internet, other devices at home and services on the host.`
  const reach = publicInternet
    ? "Programs can reach the public internet, and some tools need extra settings."
    : destinations.length === 0
      ? "Programs can't reach anything."
      : "Programs can only reach approved sites, and some tools need extra settings."
  return `${NETWORKS.proxy}. ${reach}`
}
