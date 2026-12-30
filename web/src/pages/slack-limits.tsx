import { Alert, Button, Group, NumberInput, Radio, Stack, Switch, Text } from "@mantine/core"
import { modals } from "@mantine/modals"
import { useState } from "react"

import { amount } from "../../../plugin/src/used"
import { request, type SlackBot, type SlackChannelOn, type SlackChosen, type SlackPerson, type SlackSettings, useApi, useChange } from "../api"
import { Loaded, openForm, Section } from "../parts"
import { type Choice, CommandsField, ModelChoice, useModels, WhoField } from "./slack"

/** The server takes no more than this. */
const LARGEST = 1e12

function TokensField(props: { label: string; description?: string; value: number | null; change: (value: number | null) => void }) {
  const { value, change, ...rest } = props
  return (
    <NumberInput
      {...rest}
      placeholder="No limit"
      min={1}
      max={LARGEST}
      allowDecimal={false}
      thousandSeparator=","
      hideControls
      value={value ?? ""}
      onChange={(entered) => change(entered === "" ? null : Number(entered))}
    />
  )
}

/** What each channel may use in a day. */
export function Limit({ bot }: { bot: SlackBot }) {
  const [dailyTokens, setDailyTokens] = useState(bot.dailyTokens)
  const save = useChange(() => request("PUT", "/slack-bot/limit", { dailyTokens }), { quiet: true })
  return (
    <Section
      title="Daily limit"
      about="How many tokens each channel can use in a day. It hears when 75% and 90% are used. After that, the bot stops there until the next day."
    >
      <form
        onSubmit={(event) => {
          event.preventDefault()
          save.mutate()
        }}
      >
        <Stack maw={400}>
          {bot.dailyTokens === null && (
            <Alert color="yellow" title="There is no limit yet">
              Everyone in a channel can give the bot as much work as they like, and you pay for it.
            </Alert>
          )}
          <TokensField label="Tokens for each channel in a day" value={dailyTokens} change={setDailyTokens} />
          {save.error && (
            <Alert color="red" role="alert">
              {save.error.message}
            </Alert>
          )}
          <Group justify="flex-end">
            <Button type="submit" size="xs" loading={save.isPending} disabled={dailyTokens === bot.dailyTokens}>
              Save limit
            </Button>
          </Group>
        </Stack>
      </form>
    </Section>
  )
}

/** Under a channel that is on. */
export function Own({ bot, channel, chosen }: { bot: SlackBot; channel: SlackChannelOn; chosen: SlackChosen }) {
  const { dailyTokens } = chosen.settings ?? bot
  const used = amount(chosen.tokens)
  const own = [chosen.settings && "its own settings", chosen.model && "its own model"].filter(Boolean)
  return (
    <Group gap="xs">
      <Text size="sm" c={dailyTokens !== null && chosen.tokens >= dailyTokens ? "red" : "dimmed"}>
        {dailyTokens === null ? `${used} tokens today` : `${used} of ${amount(dailyTokens)} tokens today`}
        {own.length > 0 && `, with ${own.join(" and ")}`}
      </Text>
      <Button
        size="compact-xs"
        variant="default"
        aria-label={`Settings for #${channel.name}`}
        onClick={() => openForm(`Settings for #${channel.name}`, <Settings bot={bot} channel={channel.id} chosen={chosen} />)}
      >
        Settings
      </Button>
      {chosen.model && !chosen.aiConnectionId && (
        <Text size="sm" c="red">
          The AI connection of its model is gone, so the bot doesn't work here. Choose again under Settings.
        </Text>
      )}
    </Group>
  )
}

function Settings({ bot, channel, chosen }: { bot: SlackBot; channel: string; chosen: SlackChosen }) {
  const [isOwn, setIsOwn] = useState(chosen.settings !== null)
  // Its own begin as what counts now, so nothing changes by itself.
  const [draft, setDraft] = useState<SlackSettings>(() => {
    const { commands, allowedCommands, workFor, allowFor, code, dailyTokens } = chosen.settings ?? bot
    return { commands, allowedCommands, workFor, allowFor, code, dailyTokens }
  })
  const [list, setList] = useState(draft.allowedCommands.join("\n"))
  const [hasModel, setHasModel] = useState(chosen.model !== "")
  const [model, setModel] = useState<Partial<Choice>>(chosen.aiConnectionId ? { id: chosen.aiConnectionId, model: chosen.model } : {})
  const models = useModels()
  const needsNames = isOwn && (draft.workFor !== null || draft.allowFor !== null)
  const people = useApi<SlackPerson[]>(bot.hasTokens && needsNames ? "/slack-bot/people" : undefined)
  const save = useChange(
    () =>
      request("PUT", `/slack-bot/channels/${channel}/settings`, {
        settings: isOwn ? { ...draft, allowedCommands: draft.commands === "listed" ? list.split("\n") : draft.allowedCommands } : null,
        model: hasModel ? { aiConnectionId: model.id, model: model.model } : null,
      }),
    { quiet: true, done: () => modals.closeAll() },
  )
  const change = (some: Partial<SlackSettings>) => setDraft((before) => ({ ...before, ...some }))
  const isMissing = (hasModel && !model.model?.trim()) || (isOwn && (draft.workFor?.length === 0 || draft.allowFor?.length === 0))
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        save.mutate()
      }}
    >
      <Stack>
        <Switch
          label="Another model"
          description="Instead of the one that the bot uses elsewhere."
          checked={hasModel}
          onChange={(event) => setHasModel(event.currentTarget.checked)}
        />
        {hasModel && (
          <Loaded query={models}>
            {(all) => <ModelChoice {...all} value={{ id: model.id ?? null, model: model.model ?? "" }} change={setModel} />}
          </Loaded>
        )}
        <Switch
          label="Its own settings"
          description="Then the bot's daily limit, people, commands and GitHub settings don't count here, also when you change them."
          checked={isOwn}
          onChange={(event) => setIsOwn(event.currentTarget.checked)}
        />
        {isOwn && (
          <>
            <TokensField label="Tokens in a day" value={draft.dailyTokens} change={(dailyTokens) => change({ dailyTokens })} />
            <WhoField label="Give it work and stop it" who={draft.workFor} change={(workFor) => change({ workFor })} people={people.data} />
            <WhoField label="Allow commands, if it asks" who={draft.allowFor} change={(allowFor) => change({ allowFor })} people={people.data} />
            <CommandsField label="Commands" commands={draft.commands} change={(commands) => change({ commands })} list={list} changeList={setList} />
            {bot.github && (
              <Radio.Group label="What agents may do at GitHub" value={draft.code} onChange={(code) => change({ code: code as SlackBot["code"] })}>
                <Stack gap={6} mt={6}>
                  <Radio value="pull_requests" label="Open pull requests" />
                  <Radio value="read" label="Only read" />
                </Stack>
              </Radio.Group>
            )}
          </>
        )}
        {(people.error ?? save.error) && (
          <Alert color="red" role="alert">
            {(people.error ?? save.error)?.message}
          </Alert>
        )}
        <Group justify="flex-end">
          <Button type="submit" loading={save.isPending} disabled={isMissing}>
            Save settings
          </Button>
        </Group>
      </Stack>
    </form>
  )
}
