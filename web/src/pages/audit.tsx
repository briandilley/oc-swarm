import { Button, Table, Text } from "@mantine/core"
import { useInfiniteQuery } from "@tanstack/react-query"

import { type AuditEvent, request } from "../api"
import { List, Loaded, Page, When } from "../parts"

type AuditPage = { events: AuditEvent[]; more: boolean }

export function AuditLog() {
  const log = useInfiniteQuery({
    queryKey: ["/audit"],
    queryFn: ({ pageParam }) => request<AuditPage>("GET", `/audit${pageParam ? `?before=${pageParam}` : ""}`),
    initialPageParam: 0,
    getNextPageParam: (page) => (page.more ? page.events.at(-1)?.id : undefined),
  })
  return (
    <Page title="Audit log" about="Sign-ins and changes to access, newest first.">
      <Loaded query={log}>
        {({ pages }) => (
          <>
            <List head={["Time", "Who", "What", "About", "Details"]} minWidth={760}>
              {pages
                .flatMap((page) => page.events)
                .map((event) => (
                  <Table.Tr key={event.id}>
                    <Table.Td style={{ whiteSpace: "nowrap" }}>
                      <When at={event.at} />
                    </Table.Td>
                    <Table.Td>{event.actor ?? <Text c="dimmed" size="sm">Not signed in</Text>}</Table.Td>
                    <Table.Td>{event.label}</Table.Td>
                    <Table.Td>{event.subject}</Table.Td>
                    <Table.Td>{event.detail}</Table.Td>
                  </Table.Tr>
                ))}
            </List>
            {log.hasNextPage && (
              <div>
                <Button variant="default" loading={log.isFetchingNextPage} onClick={() => log.fetchNextPage()}>
                  Show older events
                </Button>
              </div>
            )}
          </>
        )}
      </Loaded>
    </Page>
  )
}
