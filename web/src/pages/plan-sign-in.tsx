// What signing in to a Claude plan and to a ChatGPT account have in common.

import { Alert, Button, Radio, Stack, Text, TextInput } from "@mantine/core"
import { useState } from "react"
import { useNavigate, useSearchParams } from "react-router"

import { computersOf, inList } from "../../../plugin/src/computers"
import { type Machine, request, useApi, useChange } from "../api"
import { Empty, Loaded } from "../parts"

/** Where the person came from, and goes back to. In the address, so that a reload keeps it. */
export function useWayBack() {
  const [address] = useSearchParams()
  return address.get("from") === "set-up"
    ? { to: "/set-up", label: "Set up your machines", also: "?from=set-up" }
    : { to: "/ai", label: "AI connections", also: "" }
}

type Plan = { name: string; machines: { id: string }[] }

type Service = {
  /** Where the server has these plans. */
  path: "/claude-plans" | "/chatgpt-plans"
  /** The page of one of them, without its ID. */
  page: string
  /** What the first one is called, unless the person chooses another name. */
  firstName: string
  /** What the name is for. */
  aboutName: string
}

/** Has the person choose the computer, if they have several, and a name. Everything after that is
 * known to the server. */
export function ChooseComputer(service: Service) {
  const machines = useApi<Machine[]>("/machines")
  const plans = useApi<Plan[]>(service.path)
  return (
    <Loaded query={machines}>
      {(machines) => <Loaded query={plans}>{(plans) => <Choose machines={machines} plans={plans} {...service} />}</Loaded>}
    </Loaded>
  )
}

const whyNot = ({ state, noAgents }: Machine) =>
  state === "offline" ? "Offline. You can sign in once it's back." : (noAgents ?? undefined)

function Choose({ machines, plans, path, page, firstName, aboutName }: Service & { machines: Machine[]; plans: Plan[] }) {
  const navigate = useNavigate()
  const { also } = useWayBack()
  const [name, setName] = useState(plans.length ? "" : firstName)
  const [parameters] = useSearchParams()
  const [picked, setPicked] = useState(parameters.get("machine"))
  const computers = computersOf(machines).map((computer) => {
    const { machines } = computer
    // They can have several plans on the same computer.
    const has = plans.filter((plan) => plan.machines.some(({ id }) => machines.some((one) => one.id === id))).map(({ name }) => name)
    // Any of the machines leads there.
    const machine = machines.find((one) => !whyNot(one))
    return { ...computer, machine, why: machine ? undefined : whyNot(machines[0]!), has: inList(has) }
  })
  const possible = computers.filter(({ machine }) => machine)
  const chosen = possible.find(({ machines }) => machines.some(({ id }) => id === picked)) ?? (possible.length === 1 ? possible[0] : undefined)
  const start = useChange(() => request<{ id: string }>("POST", path, { machineId: chosen?.machine?.id, name }), {
    done: ({ id }) => navigate(`${page}/${id}${also}`, { replace: true, state: { isNew: true } }),
  })
  const [first, ...others] = computers
  if (!first) return <Empty>You don't have access to any machines yet.</Empty>
  return (
    <Stack
      align="flex-start"
      component="form"
      onSubmit={(event) => {
        event.preventDefault()
        start.mutate()
      }}
    >
      {others.length > 0 ? (
        <Radio.Group
          label="Where do you want to use it?"
          description="You sign in once for each computer. It counts for all your machines and sandboxes there, also later ones."
          value={chosen?.id ?? null}
          onChange={setPicked}
        >
          <Stack gap="xs" mt="xs">
            {computers.map(({ id, name, why, has }) => (
              <Radio key={id} value={id} label={name} description={why ?? (has && `Already has ${has}.`)} disabled={Boolean(why)} style={{ overflowWrap: "anywhere" }} />
            ))}
          </Stack>
        </Radio.Group>
      ) : first.why ? (
        <Alert color="yellow" role="status" title={`You can't sign in on ${first.name} now`}>
          {first.why}
        </Alert>
      ) : (
        <Text style={{ overflowWrap: "anywhere" }}>
          {first.machines.length > 1 ? "This counts for all your machines on this computer: " : "This counts for "}
          <b>{first.name}</b>. Also for every sandbox there, and for those that you make later.{first.has && ` You already have ${first.has} there.`}
        </Text>
      )}
      <TextInput
        label="Name"
        description={aboutName}
        placeholder="Work"
        value={name}
        onChange={(event) => setName(event.currentTarget.value)}
        maxLength={60}
        autoComplete="off"
      />
      <Button type="submit" disabled={!chosen || !name.trim()} loading={start.isPending}>
        Continue
      </Button>
    </Stack>
  )
}
