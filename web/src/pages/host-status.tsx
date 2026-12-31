import { Badge, Group } from "@mantine/core"

import type { Host, Usage } from "../api"
import { Online } from "../parts"

export function HostStatus({ host }: { host: Host }) {
  if (!host.online && host.revoked)
    return (
      <Badge variant="light" color="red">
        Revoked
      </Badge>
    )
  if (!host.online && host.needsUpdate)
    return (
      <Badge variant="light" color="yellow">
        {host.needsUpdate === "worker" ? "Worker needs an update" : "Server needs an update"}
      </Badge>
    )
  if (!host.joined)
    return (
      <Badge variant="light" color="gray">
        Not joined yet
      </Badge>
    )
  return (
    <Group gap={6}>
      <Online online={host.online} />
      {host.draining && <Draining />}
      {host.needsUpdate === "worker" && (
        <Badge variant="light" color="gray">
          Update the worker
        </Badge>
      )}
      {host.untestedOpenCode && (
        <Badge variant="light" color="yellow" tt="none">
          {`OpenCode ${host.untestedOpenCode}: Not tested`}
        </Badge>
      )}
    </Group>
  )
}

export const Draining = () => (
  <Badge variant="light" color="yellow">
    Draining
  </Badge>
)

/** The disk with the least space left, as a share of its size. */
export const fullestDisk = (usage: Usage | null) =>
  [...(usage?.disks ?? [])].sort((a, b) => b.usedBytes / b.bytes - a.usedBytes / a.bytes)[0]
