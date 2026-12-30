# Only the swarm's page shows a preview inside it

Riley wants to see the site while they talk to the agent that builds it. So the page of a session shows a
preview next to the conversation, in a frame. Until now, no page could put a preview into itself.

The preview stays hostile, and it stays at
[an address of its own](0038-previews-have-an-address-of-their-own.md). A frame changes two things: other websites
could try to show Riley's preview in the same way, and the browser only sends a preview's cookie there if the
cookie allows it. **So only the swarm's own page may show a preview inside it, and that preview has a cookie of
its own, which works nowhere else.**

## Two cookies for one preview

| | In a tab | Next to the session |
| --- | --- | --- |
| Cookie | `SameSite=Lax`, as before | `SameSite=None; Secure; Partitioned` |
| The browser sends it | At the preview's address | Only there, inside the swarm's page |
| The server takes it from | The preview itself, and people who go there | The preview itself |

With `SameSite=None` alone, any website could send requests with the cookie. `Partitioned` binds it to the page around the
frame. The server doesn't rely on that: with this cookie, the browser has to say (`Sec-Fetch-Site`) that the preview itself
asks. If it says nothing, the server refuses. WebSockets name where they come from (`Origin`), as before.

Even the swarm's page can't lead its frame to an address in the preview. It needs a new link, which works once. Such a link
says whether it is for a tab or for the frame, and only works there. So **Reload preview** gets a new link and starts at the
site's first page.

One cookie for both would have made tabs weaker too, for people who never use this.

## Who may show it

Every page at a preview's address names who may have it in a frame (`frame-ancestors`): the program's answers, our own small
pages, and refusals.

- In a tab, only the preview itself.
- Next to a session, also the swarm. It is the address of the page that asked for the preview, which the server had checked by then.
- Without a valid link or cookie, nobody.

A program can't change that. Next to a session, its own `frame-ancestors` is left out, because it can't know the swarm. The rest of
its policy stays, and in a tab all of it does.

The swarm's pages in turn only show frames from the previews' ports (`frame-src`). Such a policy can't name an IPv6 address, so without
a name for previews it says any host with these ports. A preview in a frame can't lead the swarm's page elsewhere, because the frame doesn't allow that
(`sandbox`).

## Where we tried it

Chromium, with previews at an IPv6 address, at `127.0.0.1` and at a name. **Safari and Firefox weren't tried.** If nothing arrives
in the frame, the page says so and offers a tab.

## What people notice

- **Signing in to one's own site may only work in a tab.** Browsers don't send a site's cookies in the frame if they have
  `SameSite=Lax`, which is usual. We can't change that for the program without making its cookies weaker.
- Links to other websites, and sign-ins there, don't open in the frame. A link of the site that opens a new tab leads to a page that
  says to open the preview again, because the frame's cookie doesn't work there.
- Without a certificate that the browser knows, someone has to accept the previews' certificate in a tab once. A frame can't ask.
- The frame and a tab each forget what an earlier sandbox left. If the frame opens first after a tab did, the tab's cookies go too. The tab
  then says that it was closed, and opens again from the swarm.

## What remains

- What a hostile preview can do is the same as in a tab, see ADR 0038. In the frame, it can look like a part of the swarm and ask for a
  password, without an address that gives it away. The warning before the first preview of a sandbox says not to enter passwords.
- **It can take over the keyboard.** We tried this with Chromium 159. For about five seconds after Riley clicked or typed in the
  frame, its page can pull the keyboard back from the conversation, and then gets what Riley types there. That goes
  on until Riley notices that nothing appears in the conversation. The page around it can neither prevent nor
  notice that. After five seconds without a click or a key in there, Chromium refuses. The warning says so.
- A browser that doesn't say where requests come from only shows previews in a tab.
- One sandbox at a time, only for its owner, and the ways a preview ends are as before. What others get through
  [a shared link](0076-people-share-a-preview-with-a-link.md) never opens inside the page. A page takes its frame away when the preview
  closes, also if nobody looks at that page. If only the session ends, it does so once someone looks. It hears at once if another page of the same browser shows another
  sandbox, and otherwise asks the server every few seconds. Browsers slow that down for pages that nobody looks at.
