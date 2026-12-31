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

## It can't keep the keyboard

A page in a frame can ask for the keyboard while Riley writes to the agent, and then gets what Riley types. Browsers differ in when they
allow that:

| We tried | A page in a frame gets the keyboard |
| --- | --- |
| Chromium 161 | For about five seconds after someone used that page |
| Firefox 162 | At any time |
| Safari | Not known. The WebKit that comes with Playwright isn't Safari, and ended here before it showed a page |

Three things are against that:

1. **The browser refuses, if it can.** The frame has no right to `focus-without-user-activation`. Only Chromium knows that, since version 158.
   It still allows it for the five seconds.
2. **The page notices.** When a field loses the keyboard to the frame, what Riley did last says whether they went there. Right
   after a key other than Tab, or while the frame is hidden, that can't be. Then the page takes the frame away, gives the keyboard back to the
   field and says why. Before the next preview of that sandbox, the warning appears again.
3. **Both sides are only next to each other in a browser that is surely a Chromium with the first protection.** It has to say both. Any
   other, also one that we don't know, shows one side at a time, as on a phone. While Riley sees the preview, the page has nothing that takes
   text or an answer for the agent, and no dialog. If the agent asks something meanwhile, the page only says so. While Riley writes, the
   frame is hidden.

The page must never do this to someone who went there on purpose. So how long it takes "right after" depends on what it knows:

| What Riley uses | How long after their last key or click it can't have been them |
| --- | --- |
| Only a mouse, which isn't over the preview | 6 seconds, which is longer than Chromium's five |
| Only the keyboard so far, or a computer that also has a touch screen | 1 second. A screen reader, or a finger on the preview, tells the page nothing |
| Fingers | Half a second after a key, and 0.3 seconds after a tap |
| A mouse that was over the preview all the time | 0.3 seconds |
| A mouse that came to the preview after that, Tab, or VoiceOver's keys | Not at all |

Input methods and on-screen keyboards report keys too, if not which ones. When someone taps into the preview, an input method ends with
text but without a key, so that doesn't count.

**What remains:** the frame may get the key that comes before it is gone. Usually that is none or one, and more on a slow computer. In
Chromium with both sides open, someone without a mouse, or with a touch screen, who used the preview and then waits before they write can still lose what they type,
until they notice that it doesn't appear. The warning says so.

## Where we tried it

Chromium, with previews at an IPv6 address, at `127.0.0.1` and at a name. **Safari wasn't tried, and in Firefox
only the rule for the keyboard was,** on a page of its own. If nothing arrives in the frame, the page says so and offers a tab.

## What people notice

- **Signing in to one's own site may only work in a tab.** Browsers don't send a site's cookies in the frame if they have
  `SameSite=Lax`, which is usual. We can't change that for the program without making its cookies weaker.
- Links to other websites, and sign-ins there, don't open in the frame. A link of the site that opens a new tab leads to a page that
  says to open the preview again, because the frame's cookie doesn't work there.
- Without a certificate that the browser knows, someone has to accept the previews' certificate in a tab once. A frame can't ask.
- The browser's own dialogs, such as for printing or `confirm`, don't open in the frame (`allow-modals` is missing). A page could hold up
  the conversation with them. Chromium shows most of them in no such frame anyway. They work in a tab.
- The frame and a tab each forget what an earlier sandbox left. If the frame opens first after a tab did, the tab's cookies go too. The tab
  then says that it was closed, and opens again from the swarm.

## What remains

- What a hostile preview can do is the same as in a tab, see ADR 0038. In the frame, it can look like a part of the swarm and ask for a
  password, without an address that gives it away. The warning before the first preview of a sandbox says not to enter passwords.
- **It can get some of what Riley types,** see above: what arrives before the frame is gone, and more if the page can't tell.
- A browser that doesn't say where requests come from only shows previews in a tab.
- One sandbox at a time, only for its owner, and the ways a preview ends are as before. What others get through
  [a shared link](0077-people-share-a-preview-with-a-link.md) never opens inside the page. A page takes its frame away when the preview
  closes, also if nobody looks at that page. If only the session ends, it does so once someone looks. It hears at once if another page of the same browser shows another
  sandbox, and otherwise asks the server every few seconds. Browsers slow that down for pages that nobody looks at.
