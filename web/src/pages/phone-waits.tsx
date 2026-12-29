import { Alert } from "@mantine/core"

import { type PhonesState, type Status, useApi } from "../api"

/** Why someone's own phone doesn't get in right now. The app itself may only say that something went wrong. */
export function PhoneWaits({ status }: { status: Status }) {
  const { waits, certificate } = useApi<PhonesState>("/phones", 10).data ?? {}
  // Nobody hears it otherwise, because the app only says that something is wrong with the certificate.
  if (!waits && certificate?.isNew)
    return (
      <Alert color="yellow" title="Your phones have to be added again" role="status">
        The swarm's address has changed since you last used one, and its certificate for phones with it. Install the new one
        and add the phone again under "Add a phone". You can then remove the old certificate from the phone.
      </Alert>
    )
  if (!waits) return null
  const manages = status.user?.administrator
  return waits === "full" ? (
    <Alert color="yellow" title="Your phone has to wait" role="status">
      Other people use the swarm from their phones right now, and there is no room for one more. Yours gets in by itself
      once one of them is done, if the app stays open. This web page works as always.
      {manages && " For more people at once, set SWARM_PHONES_MEMORY, as the guide about phones says."}
    </Alert>
  ) : (
    <Alert color="yellow" title="Phones can't connect right now" role="status">
      The part of the swarm that phones use doesn't answer. Your agents and this web page aren't affected.{" "}
      {manages ? "Look at the log of the container for phones." : "If this stays, tell an administrator."}
    </Alert>
  )
}
