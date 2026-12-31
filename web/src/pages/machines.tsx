import { Anchor, Badge, Button, Table, Text } from "@mantine/core"
import type { ReactNode } from "react"
import { Link, useParams } from "react-router"

import { type Machine, request, systemLabel, useApi, useChange } from "../api"
import { ABOUT_DIRECT, describeNetwork } from "../network"
import { Empty, Facts, List, Loaded, Online, Page } from "../parts"
import { OwnShareText } from "./limits"
import { LeftSandboxes, Sandboxes } from "./sandboxes"
import { PlansToSignIn } from "./setup"

/** Whether a session could start there, in either kind of sandbox. */
const takesSessions = ({ unavailable, noAgents, personal }: Machine) =>
  !noAgents && [unavailable, ...personal.map((one) => one.unavailable)].includes(null)

const State = ({ state }: Pick<Machine, "state">) =>
  state === "draining" ? (
    <Badge variant="light" color="yellow">
      Draining, no new work
    </Badge>
  ) : (
    <Online online={state === "online"} />
  )

export function Machines({ administrator }: { administrator: boolean }) {
  const machines = useApi<Machine[]>("/machines")
  return (
    <Page
      title="Your machines"
      action={
        machines.data &&
        machines.data.length > 0 && (
          <Button size="xs" variant={machines.data.some(({ personal }) => personal.length) ? "default" : "filled"} component={Link} to="/set-up">
            Set up your machines
          </Button>
        )
      }
    >
      <Loaded query={machines}>
        {(all) => (
          <>
          {all.length === 0 ? (
            <Empty>
              You don't have access to any machines yet.{" "}
              {administrator ? (
                <>
                  Being an administrator doesn't give you access by itself. Open a machine under{" "}
                  <Anchor component={Link} to="/hosts">
                    Hosts
                  </Anchor>{" "}
                  and add yourself or a group.
                </>
              ) : (
                "Ask an administrator to add you to one."
              )}
            </Empty>
          ) : (
            <List head={["Machine", "System", "Status", "Your share", "Your sandbox"]} minWidth={640}>
              {all.map((machine) => (
                <Table.Tr key={machine.id}>
                  <Table.Td>
                    <Anchor component={Link} to={`/machines/${machine.id}`}>
                      {machine.name}
                    </Anchor>
                  </Table.Td>
                  <Table.Td>{systemLabel(machine.system)}</Table.Td>
                  <Table.Td>
                    <State state={machine.state} />
                  </Table.Td>
                  <Table.Td>
                    <OwnShareText share={machine.share} />
                  </Table.Td>
                  <Table.Td>
                    {machine.personal.length > 0 ? "Already set up" : machine.unavailable ? <NotNow why={machine.unavailable} /> : <SetUp machine={machine} />}
                  </Table.Td>
                </Table.Tr>
              ))}
            </List>
          )}
          <LeftSandboxes machines={all} />
          </>
        )}
      </Loaded>
    </Page>
  )
}

const NotNow = ({ why }: { why: string }) => (
  <>
    Can't be set up now
    <Text size="sm" c="dimmed">
      {why}
    </Text>
  </>
)

export function SetUp({ machine }: { machine: Machine }) {
  const setUp = useChange(() => request("POST", `/machines/${machine.id}/set-up`))
  return (
    <Button
      size="xs"
      aria-label={`Set up ${machine.name}`}
      disabled={Boolean(machine.unavailable)}
      loading={setUp.isPending}
      onClick={() => setUp.mutate()}
    >
      Set up
    </Button>
  )
}

export function MachinePage() {
  const machine = useApi<Machine>(`/machines/${useParams().id}`)
  return (
    <Loaded query={machine}>
      {(machine) => (
        <Page
          title={machine.name}
          up={[{ to: "/", label: "Your machines" }]}
          action={
            takesSessions(machine) && (
              <Button size="xs" component={Link} to={`/sessions/new?machine=${machine.id}`}>
                Start session
              </Button>
            )
          }
        >
          <Facts
            facts={[
              ["Status", <State state={machine.state} />],
              ["System", systemLabel(machine.system)],
              ...(machine.direct ? [["Sandboxes", ABOUT_DIRECT] satisfies [string, string]] : []),
              ...(machine.network ? [["Network", describeNetwork(machine)] satisfies [string, ReactNode]] : []),
              ["Your share", <OwnShareText share={machine.share} />],
              ...(machine.room === null
                ? []
                : [["Room", `${machine.room} more ${machine.room === 1 ? "sandbox" : "sandboxes"}`] satisfies [string, string]]),
            ]}
          />
          {!machine.unavailable && machine.noAgents && <Text c="dimmed">{machine.noAgents}</Text>}
          <PlansToSignIn machine={machine} />
          <Sandboxes machine={machine} setUp={<SetUp machine={machine} />} />
        </Page>
      )}
    </Loaded>
  )
}
