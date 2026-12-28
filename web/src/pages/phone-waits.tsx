import { Alert } from "@mantine/core"

import { type PhonesState, type Status, useApi } from "../api"

/** Why someone's own phone doesn't get in right now. The app itself may only say that something went wrong. */
export function PhoneWaits({ status }: { status: Status }) {
  const waits = useApi<PhonesState>("/phones", 10).data?.waits
  if (!waits) return null
  const manages = status.user?.administrator
  return waits === "full" ? (
    <Alert color="yellow" title="Your phone has to wait" role="status">
      As many people as the swarm has room for use it from their phones right now. Yours gets in by itself once one of
      them is done, if the app stays open. This web page works as always.
      {manages && " For more people at once, give the container for phones more memory."}
    </Alert>
  ) : (
    <Alert color="yellow" title="Phones can't connect right now" role="status">
      The part of the swarm that phones use doesn't answer. Your agents and this web page aren't affected.{" "}
      {manages ? "Look at the log of the container for phones." : "If this stays, tell an administrator."}
    </Alert>
  )
}
