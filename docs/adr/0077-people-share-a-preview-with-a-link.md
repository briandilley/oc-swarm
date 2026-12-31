# People share a preview with a link

Riley wants Alex to look at the site that an agent builds. Until now, only Riley could, because a preview belongs to one person in one
browser. **So Riley can share one port of a sandbox with a link. Whoever has the link and is signed in can open a preview of that port, and
gets nothing else of the sandbox.**

Nobody without an account gets in. What runs there is unfinished, and often has no sign-in of its own.

## Why a link, and no list of people

Riley would have to see everyone who has an account to choose from. Only administrators see that. A link needs no such list, and Riley sends it
the way they talk to Alex anyway. Whoever passes it on lets others with an account in too, and the page says so.

## Two secrets

- **The link** says what may be opened. It works as often as someone needs it, and leads to a page of the swarm. The server only keeps its hash, so
  it can't show the link again. A new link means to stop sharing and to share again, so there is never an old one that Riley forgot.
- **The pass** is the cookie of a preview, as in [ADR 0038](0038-previews-have-an-address-of-their-own.md). Each visitor gets one for
  their own browser, through a link that works once. Riley's is never handed over.

The secret is in the path of the link. After `#`, it would get lost when Alex first has to sign in, possibly at a provider. The swarm's
pages send no address to other sites (`Referrer-Policy`), and the preview is opened from the swarm without one. A proxy that writes down
addresses has the link in its log. It is worth nothing there without an account.

A link that is wrong, old or stopped gets the same answer.

## What visitors get

- Always one port, whatever answers there. They see Riley's username and the port, and whether the sandbox runs.
- The same warning as before Riley's first preview of a sandbox, and that they use Riley's real site. The page of the link shows it whenever
  the preview isn't open yet. For Alex, this is code of someone else, so the link never opens it by itself.
- A preview in a tab. Next to a conversation, there is only one's own.
- One sandbox at a time in each browser, also among those that others share. The rest of ADR 0038 stays as it is for them.

If Riley opens their own link, they get their own preview.

## How it ends

| What happens | Who is cut off |
| --- | --- |
| Riley stops sharing, also while the sandbox doesn't run | All visitors, at once |
| 7 days are over | All visitors, within seconds |
| Riley loses access to the machine or their account | All visitors, for good. It isn't shared again if Riley gets access back, also if they shared it in the same instant |
| Riley resets or deletes the sandbox | All visitors, for good. The new sandbox after a reset shares nothing |
| The sandbox stops, sleeps or loses its host | All visitors. The link works again once it runs |
| Alex signs out or loses their account | Alex |
| Alex doesn't use it for a day | Alex. They can open it again |

Riley's own preview doesn't end with the others.

It is in the database, so a restart of the server doesn't end it. Open previews are only in memory, so visitors open theirs again.
**A restored server shares nothing.** Riley may have stopped sharing after the backup was made, and the backup doesn't know.

## Visitors can't use up what is Riley's

- They can't wake the sandbox, and their use doesn't count, so it falls asleep as if they weren't there.
- All visitors of a sandbox together have at most 32 connections to it. Riley's own preview still has room then.
- A person shares at most 16 ports.

## What administrators know

The server doesn't list anywhere what people share, and doesn't write it into the audit log. It is about what Riley works on, as conversations
are. Whoever runs the server can still find out in its database, as with everything there.

## What remains

- A visitor can do with the site what Riley can, and see what it shows. If it has a page that deletes everything, so can they.
- A site that a visitor opened can do in their browser what ADR 0038 names under what remains, also in their home network.
- What the site learns about its visitors, Riley's sandbox learns, such as what they type.
- **An old tab can read some cookies of the next preview, and that may now be someone else's code.** ADR 0038 accepted this when all previews of
  a browser were Riley's own. If Alex leaves the tab of Riley's site open and then opens a preview of their own sandbox, scripts in the old tab
  can read those cookies of Alex's site that scripts may read, change them and send them away. It works the other way around too. Cookies
  that scripts can't read are safe, and so is the swarm's own. The page tells people to close old previews first, and nothing enforces that.
