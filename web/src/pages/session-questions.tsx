import { Badge, Box, Button, Code, Group, Loader, Paper, Stack, Text, Textarea, Title } from "@mantine/core"
import { useState } from "react"

import { REFUSING, wanted } from "../../../plugin/src/conversation"
import { inLine } from "../../../plugin/src/text"
import { type Answer, request, type OpenSession, useChange } from "../api"
import type { Question } from "../conversation"
import { useHowToWork } from "../without-asking"
import { Output, Inputs } from "./session-items"

const LONGEST_REASON = 2_000
/** On a phone, all answers fit next to each other. */
const PADDING = { base: 6, sm: 14 }

/** Something the agent only does once its owner allows it. Shows exactly what that is. */
export function QuestionCard(props: { question: Question; session: OpenSession; answered?: Answer }) {
  const { question, session, answered } = props
  const [refusing, setRefusing] = useState(false)
  const [reason, setReason] = useState("")
  const answer = useChange(
    (answer: { answer: Answer; reason?: string }) =>
      request("POST", `/sessions/${session.id}/questions/${encodeURIComponent(question.id)}`, answer),
    { quiet: true },
  )
  // That answers this question too.
  const everythingAfter = useHowToWork(session)
  const { title, about, command, inputs, session: everything } = wanted(question)
  return (
    <Paper
      withBorder
      component="section"
      aria-label="The agent asks"
      style={{ borderColor: "var(--mantine-color-yellow-outline)" }}
    >
      <Stack gap="xs" p="sm">
        <Group gap="xs">
          <Title order={2} size="h5" style={{ overflowWrap: "anywhere" }}>
            {title}
          </Title>
          {question.subagent && (
            <Badge variant="light" color="gray">
              Subagent
            </Badge>
          )}
        </Group>
        {about && (
          <Text size="sm" style={{ overflowWrap: "anywhere", whiteSpace: "pre-line" }}>
            {about}
          </Text>
        )}
        <Box bg="var(--mantine-color-default-hover)" style={{ borderRadius: "var(--mantine-radius-default)" }}>
          {command !== undefined && <Output>{command}</Output>}
          <Inputs all={inputs} />
        </Box>
        {session.endedBecause || session.stoppedBecause || session.stopping ? (
          <Text size="sm" c="dimmed">
            Nobody can answer this any more.
          </Text>
        ) : question.unknown ? (
          <Text size="sm">This page is too old to show what this means. Reload it, then answer.</Text>
        ) : answered ? (
          <Group gap="xs" c="dimmed">
            <Loader size="xs" type="dots" />
            <Text size="sm">Sending your answer</Text>
          </Group>
        ) : refusing ? (
          <form
            onSubmit={(event) => {
              event.preventDefault()
              answer.mutate({ answer: "refuse", reason })
            }}
          >
            <Textarea
              label="Reason"
              description={REFUSING[question.shared ? "shared" : "own"]}
              value={reason}
              onChange={(event) => setReason(event.currentTarget.value)}
              maxLength={LONGEST_REASON}
              autosize
              maxRows={6}
              data-autofocus
              autoFocus
            />
            <Group gap="xs" mt="xs">
              <Button type="submit" size="xs" color="red" loading={answer.isPending}>
                Refuse
              </Button>
              <Button size="xs" variant="default" onClick={() => setRefusing(false)}>
                Back
              </Button>
            </Group>
          </form>
        ) : (
          <>
            <Group gap={6}>
              <Button size="xs" px={PADDING} loading={answer.isPending} onClick={() => answer.mutate({ answer: "once" })}>
                Allow once
              </Button>
              {everything && (
                <Button
                  size="xs"
                  px={PADDING}
                  variant="light"
                  disabled={answer.isPending}
                  onClick={() => answer.mutate({ answer: "session" })}
                >
                  Allow for this session
                </Button>
              )}
              <Button
                size="xs"
                px={PADDING}
                variant="light"
                color="red"
                disabled={answer.isPending}
                onClick={() => setRefusing(true)}
              >
                Refuse
              </Button>
            </Group>
            {/* Shared tools ask either way. */}
            {!question.shared && !session.bot && session.mayWorkWithoutAsking && (
              <Button
                size="compact-xs"
                variant="subtle"
                style={{ alignSelf: "flex-start" }}
                disabled={answer.isPending}
                loading={everythingAfter.isPending}
                onClick={() => everythingAfter.mutate(true)}
              >
                Allow this and everything after it
              </Button>
            )}
            {everything && (
              <Text size="xs" c="dimmed" style={{ overflowWrap: "anywhere" }}>
                {everything}{" "}
                {question.similar.map((pattern) => (
                  <Code key={pattern} mr={4}>
                    {inLine(pattern)}
                  </Code>
                ))}
              </Text>
            )}
          </>
        )}
        {answer.error && (
          <Text c="red" size="sm" role="alert">
            {answer.error.message}
          </Text>
        )}
      </Stack>
    </Paper>
  )
}
