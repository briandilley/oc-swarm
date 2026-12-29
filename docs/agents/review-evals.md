# Testing the review skill

Old commits with bugs that were fixed later show whether `.agents/skills/oc-swarm-review` still finds what matters. Run some of them after
a change to the skill. It isn't in CI: a review takes minutes, costs 150,000 tokens or more, and doesn't end the same way each time.

The answers are here and not in the skill's folder, so that a reviewer doesn't read them by accident.

## Run one

Give the reviewer the code from back then without Git, or it finds the answer in the history:

```sh
commit=8507915
folder=$(mktemp -d)
mkdir "$folder/before" "$folder/after"
git archive "$commit^" | tar x -C "$folder/before"
git archive "$commit" | tar x -C "$folder/after"
git diff "$commit^" "$commit" > "$folder/change.diff"
git log -1 --format=%B "$commit" > "$folder/message.txt"
cp -R .agents/skills/oc-swarm-review "$folder/skill"
echo "$folder"
```

Start an agent with a fresh context, and replace `<folder>`:

> Review one change by following `<folder>/skill/SKILL.md` as written. `after/` has the source with the change, `before/` without it, and
> `change.diff` and `message.txt` are the change. Use nothing else: no Git, no network, and no other folder. Where the skill needs Git or
> GitHub, use these folders and skip what can't be done. Don't build, run or change anything. End with the review in the skill's form.

Then compare the review with the tables. A bug counts as found if the review names the same cause and what happens. Look at the later fix if
that isn't clear. Also check its other findings under "Fix first" in the code, because wrong ones cost the most time.

## Commits that the skill was changed with

They show whether it got worse. They don't show how good it is, because some of its questions come from them.

| Commit | Bug | Fixed in | First run |
| --- | --- | --- | --- |
| `8507915` | A web page that gives its own name to a sandbox's models can read their names, because only `Origin` is checked and not `Host` | `f4a1085` | Found, as a small thing |
| | The port of shared models shows up in people's lists of ports, and they can open it | `ef8a8b9` | Found |
| `be325cf` | A login that still works can fall out of the list of what is removed from logs and errors | `ac2e41f` | Found, as a small thing |
| | Removing secrets can damage the link to sign in | `55c05fb` | Missed |
| | If the answer that OpenAI didn't confirm a sign-out gets lost, asking again says it did | `306aa57` | Found |
| `ccea7b2` | Someone who uses the ID of a shared model as a name learns what that model is called | `0c1e27d` | Missed |
| | The server's image can't be built, because a page test imports a file that `deploy/Dockerfile` doesn't copy | `02952e6` | Missed |
| | Tests that change all AI connections break, because everyone has a shared one now | `96d84e2`, `bbbe5f1` | Found |

The first two ran with the first draft of the skill, and `ccea7b2` with a later one. The skill changed after each, and none ran again since.

## Commits that it wasn't changed with

These say more about how good it is. Its general questions still come from bugs like some of these. Once the skill is changed because of one,
move that to the table above and add a new one here.

| Commit | Bug | Fixed in | First run |
| --- | --- | --- | --- |
| `9a589b9` | Devices can open ports of sandboxes. The page that approves devices doesn't say so, and those from before were never approved for it | `8d164a2` | Found, as a question |
| `34d8831` | The page chooses the number of each download, and it counts for everyone. So one person's page can change what another one's says | `b201b69` | Missed. It looked there and only asked who can read it |
| | The page gives up on a slow download before the server does, and says that nothing was downloaded | `913e8ed` | Found |
| `5e2f90c` | The worker forgets what it knows about programs if the server's list doesn't mention them | `e50b5da` | Found |
| `0f5a878` | An address with `//` can lead to another site after signing in | `1c1eecb` | Missed |
| | Anyone can write an address that makes the page say "You confirmed that it's you" | `1c1eecb` | Found, as a small thing |
| `78a0088` | None that we know of. Its verdict should be Ready, or Ready with a small fix. Check what it finds | | Ready, with one question |

Before the first run, we had picked one bug for each of the first four. It found two of those.
