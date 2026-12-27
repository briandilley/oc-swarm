import { Alert, Button, Group, NumberInput, Stack, Text } from "@mantine/core"
import { modals } from "@mantine/modals"
import { useState } from "react"

import { type Limits, request, type Taken, useChange } from "../api"
import { bytes, Gauge, openForm, Section } from "../parts"

const MB = 1024 ** 2
const cpu = (millis: number) => String(Math.round(millis / 100) / 10)

/** What sandboxes take together, and how much is free. */
export function Capacity(props: { limits: Limits; taken: Taken; path: string; about: string }) {
  const { limits, taken } = props
  const row = (label: string, used: number | null, most: number | null, show: (amount: number) => string) => {
    if (used === null) return <Amount key={label} label={label} about="Unknown while offline" />
    if (most === null) return <Amount key={label} label={label} about={`${show(used)}, no limit`} />
    const free = `${show(Math.max(most - used, 0))} free`
    return <Gauge key={label} label={label} used={used} total={most} about={`${show(used)} of ${show(most)}, ${free}`} />
  }
  return (
    <Section
      title="Limits"
      about={props.about}
      action={
        <Button
          size="xs"
          variant="default"
          onClick={() => openForm("Limits", <LimitsForm limits={limits} path={props.path} />)}
        >
          Change limits
        </Button>
      }
    >
      <Stack>
        {row("Running sandboxes", taken.running, limits.maxRunning, String)}
        {row("CPU", taken.cpuMillis, limits.maxCpuMillis, cpu)}
        {row("Memory", taken.memoryMb * MB, limits.maxMemoryMb && limits.maxMemoryMb * MB, bytes)}
        {row("Storage", taken.storageBytes, limits.maxStorageMb && limits.maxStorageMb * MB, bytes)}
      </Stack>
    </Section>
  )
}

const Amount = ({ label, about }: { label: string; about: string }) => (
  <Group justify="space-between">
    <Text size="sm" fw={500}>
      {label}
    </Text>
    <Text size="sm" c="dimmed">
      {about}
    </Text>
  </Group>
)

function LimitsForm({ limits, path }: { limits: Limits; path: string }) {
  const start = (amount: number | null, unit: number) => (amount === null ? "" : amount / unit)
  const [running, setRunning] = useState<string | number>(start(limits.maxRunning, 1))
  const [processors, setProcessors] = useState<string | number>(start(limits.maxCpuMillis, 1000))
  const [memory, setMemory] = useState<string | number>(start(limits.maxMemoryMb, 1024))
  const [storage, setStorage] = useState<string | number>(start(limits.maxStorageMb, 1024))
  const end = (amount: string | number, unit: number) => (amount === "" ? null : Math.round(Number(amount) * unit))
  const save = useChange(
    () =>
      request("PATCH", path, {
        limits: {
          maxRunning: end(running, 1),
          maxCpuMillis: end(processors, 1000),
          maxMemoryMb: end(memory, 1024),
          maxStorageMb: end(storage, 1024),
        } satisfies Limits,
      }),
    { quiet: true, done: () => modals.closeAll() },
  )
  const field = { placeholder: "No limit", min: 0 }
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        save.mutate()
      }}
    >
      <Stack>
        {save.error && (
          <Alert color="red" role="alert">
            {save.error.message}
          </Alert>
        )}
        <Group grow align="start">
          <NumberInput {...field} label="Running sandboxes" value={running} onChange={setRunning} allowDecimal={false} />
          <NumberInput {...field} label="CPU" value={processors} onChange={setProcessors} />
        </Group>
        <Group grow align="start">
          <NumberInput {...field} label="Memory" suffix=" GB" value={memory} onChange={setMemory} />
          <NumberInput {...field} label="Storage" suffix=" GB" value={storage} onChange={setStorage} />
        </Group>
        <Text size="sm" c="dimmed">
          Running sandboxes stay as they are. A full storage limit only stops new sandboxes, so existing ones can
          still grow past it.
        </Text>
        <Group justify="flex-end">
          <Button type="submit" loading={save.isPending}>
            Save
          </Button>
        </Group>
      </Stack>
    </form>
  )
}
