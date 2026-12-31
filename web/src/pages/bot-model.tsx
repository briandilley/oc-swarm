import { Alert, Button, Group, List as MantineList, Select, Stack, Table, Text } from "@mantine/core"
import { modals } from "@mantine/modals"
import { useState } from "react"
import { useNavigate } from "react-router"

import { computersOf, plansOf } from "../../../plugin/src/computers"
import { type AgentModels, type AiConnection, type Bot, CHATGPT_PLANS, type ChatgptPlan, CLAUDE_PLANS, type ClaudePlan, type Machine, request, useApi, useChange } from "../api"
import { confirm, List, Loaded, openForm, Section } from "../parts"
import { AccountState, AddForm, find, Plan, PlanState, SignOutOfChatgpt, SignOutOfClaude } from "./ai"
import { Form, useBotChange } from "./bots"
import { CHATGPT, CLAUDE, ofBot } from "./plan-sign-in"
import { ModelField } from "./sessions"

type Connections = { own: AiConnection[]; shared: AgentModels | null; notForBot: { name: string; why: string }[] }

/** What the agents of a bot answer with. */
export function Works({ bot }: { bot: Bot }) {
  const path = `/bots/${bot.id}`
  const connections = useApi<Connections>(`${path}/ai-connections`, 30)
  const claude = useApi<ClaudePlan[]>(path + CLAUDE_PLANS, 5)
  const chatgpt = useApi<ChatgptPlan[]>(path + CHATGPT_PLANS, 5)
  const [draft, setDraft] = useState<{ id: string; model: string }>()
  const save = useBotChange(bot, (name: string) => ({ model: { aiConnectionId: id, name } }), true)
  const add = () => openForm("Add an AI connection", <AddForm path={`${path}/ai-connections`} added={(id) => setDraft({ id, model: "" })} />)
  const { id, model } = draft ?? { id: bot.aiConnectionId, model: bot.model }
  const plans = [...plansOf<ClaudePlan | ChatgptPlan>(claude.data ?? []), ...plansOf<ClaudePlan | ChatgptPlan>(chatgpt.data ?? [])]
  return (
    <Section
      title="Model"
      about="What its agents answer with, from the next message on."
      action={
        <Button size="xs" variant="default" onClick={add}>
          Add connection
        </Button>
      }
    >
      <Loaded query={connections}>
        {({ own, shared, notForBot }) => {
          const usable = plans.filter((plan) => plan.id === id || plan.logins.some(({ usable }) => usable))
          const data = [
            { group: "Its AI connections", items: own.map(({ id, name }) => ({ value: id, label: name })) },
            { group: "In the swarm", items: shared ? [{ value: shared.id, label: "Shared local models" }] : [] },
            { group: "Only for you", items: usable.map(({ id, name }) => ({ value: id, label: name })) },
          ].filter(({ items }) => items.length)
          return (
            <Stack>
              {data.length === 0 ? (
                <Text size="sm">
                  It needs an AI connection of its own, with a key that you enter here. Your other AI connections stay
                  apart, so you see what the bot costs.
                </Text>
              ) : (
                <Form
                  save={() => save.mutate(model.trim(), { onSuccess: () => setDraft(undefined) })}
                  saving={save.isPending}
                  error={save.error}
                  button="Save model"
                  disabled={!draft || !model.trim()}
                >
                  <Select
                    label="AI connection"
                    placeholder="Choose one"
                    data={data}
                    value={id}
                    onChange={(id) => id && setDraft({ id, model: "" })}
                    allowDeselect={false}
                  />
                  {id && (
                    <ModelField
                      key={id}
                      path={`${path}/ai-connections`}
                      connection={id}
                      shared={shared?.id === id}
                      value={model}
                      change={(model) => setDraft({ id, model })}
                    />
                  )}
                </Form>
              )}
              {own.length > 0 && (
                <List head={["Name", "Service", ""]}>
                  {own.map((one) => (
                    <Connection key={one.id} path={path} connection={one} />
                  ))}
                </List>
              )}
              {notForBot.length > 0 && (
                <Alert color="gray" title="Shared models that this bot can't use">
                  <MantineList size="sm">
                    {notForBot.map(({ name, why }) => (
                      <MantineList.Item key={name}>
                        {name}: {why}
                      </MantineList.Item>
                    ))}
                  </MantineList>
                </Alert>
              )}
              <OwnPlans bot={bot} claude={claude.data ?? []} chatgpt={chatgpt.data ?? []} />
            </Stack>
          )
        }}
      </Loaded>
    </Section>
  )
}

function Connection({ path, connection }: { path: string; connection: AiConnection }) {
  const { id, name, provider, address } = connection
  const disconnect = useChange(() => request<{ maybeOn: string[] }>("DELETE", `${path}/ai-connections/${id}`), {
    done: ({ maybeOn }) => {
      if (maybeOn.length)
        modals.open({
          title: `${name} may still be in use`,
          children: (
            <Text size="sm" role="alert">
              Nothing new can use it, but it may still be on: {maybeOn.join(", ")}. To end that now, revoke the key at
              its service.
            </Text>
          ),
        })
    },
  })
  return (
    <Table.Tr>
      <Table.Td style={{ overflowWrap: "anywhere" }}>{name}</Table.Td>
      <Table.Td style={{ overflowWrap: "anywhere" }}>{address ?? find(provider)?.label}</Table.Td>
      <Table.Td ta="right">
        <Button
          size="xs"
          variant="default"
          aria-label={`Disconnect ${name}`}
          loading={disconnect.isPending}
          onClick={() =>
            confirm({
              title: `Disconnect ${name}?`,
              text: "Agents of the bot that use it stop. This deletes the key here. It keeps working elsewhere until you also revoke it at its service.",
              action: "Disconnect",
              run: () => disconnect.mutate(),
            })
          }
        >
          Disconnect
        </Button>
      </Table.Td>
    </Table.Tr>
  )
}

/** Its owner signs in once more for the bot, because only its own agent daemon has that login. */
function OwnPlans({ bot, claude, chatgpt }: { bot: Bot; claude: ClaudePlan[]; chatgpt: ChatgptPlan[] }) {
  const navigate = useNavigate()
  const machines = useApi<Machine[]>("/machines", 30)
  // Only where it works. It can have logins from before elsewhere.
  const computers = computersOf((machines.data ?? []).filter(({ id }) => id === bot.machineId))
  const hasOthers = bot.guests.length > 0
  const isReady = bot.machineId !== null && !hasOthers
  return (
    <Stack gap="xs">
      <Text size="sm" fw={500}>
        Your own Claude or ChatGPT plan
      </Text>
      <Text size="sm" c="dimmed">
        {hasOthers
          ? "Those plans are only for you, so this bot can't use them while others may talk to it."
          : "Only works while nobody else may talk to this bot, because those plans are only for you. You sign in once more for it."}
      </Text>
      {(claude.length > 0 || chatgpt.length > 0) && (
        <List head={["Name", "Machines", ""]} minWidth={300}>
          {plansOf(claude).map((plan, _, all) => (
            <Plan
              key={plan.id}
              {...{ service: ofBot(CLAUDE, bot.id), plan, all, computers }}
              state={(plan) => <PlanState plan={plan} />}
              end={(plan, where) => <SignOutOfClaude plan={plan} where={where} service={ofBot(CLAUDE, bot.id)} />}
            />
          ))}
          {plansOf(chatgpt).map((plan, _, all) => (
            <Plan
              key={plan.id}
              {...{ service: ofBot(CHATGPT, bot.id), plan, all, computers }}
              state={(plan) => <AccountState plan={plan} />}
              end={(plan, where) => <SignOutOfChatgpt plan={plan} where={where} service={ofBot(CHATGPT, bot.id)} />}
            />
          ))}
        </List>
      )}
      <Group>
        <Button size="xs" variant="default" disabled={!isReady} onClick={() => navigate(`/bots/${bot.id}/claude`)}>
          Sign in to Claude
        </Button>
        <Button size="xs" variant="default" disabled={!isReady} onClick={() => navigate(`/bots/${bot.id}/chatgpt`)}>
          Sign in to ChatGPT
        </Button>
      </Group>
    </Stack>
  )
}
