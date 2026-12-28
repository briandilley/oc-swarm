# Files of a prompt wait on the server, and agents get them as files

People add files to a prompt, such as a screenshot, a log or a photo from a phone. They do that
on the web page or in OpenCode, for a new session or a running one. Before this, a prompt was
only text, and the way in was to [upload a file](0029-files-pass-through-the-server.md) to the
sandbox first and then tell the agent where it is. That needs a sandbox that runs, and an agent
never sees such a picture by itself.

**The agent gets every file as a file in its sandbox.** Its tools can open it there, whatever
the model can do. Pictures are also shown to the AI, which is the only way for it to see them.

## How they get there

- A file is sent to the server before its prompt, under an ID that the sender chose. The prompt
  then names the IDs. The server takes the prompt with all of its files or not at all, so one
  that is sent again after a lost connection counts once, and never with half of its files.
- Files wait with their prompt while the host is away or the sandbox starts. The server encrypts
  them in parts of 1 MB, like other secrets, and deletes the contents once they are in the
  sandbox or the prompt is taken back. A file that no prompt names goes after an hour.
- The sandbox helper writes them to `.swarm-files/<prompt>/<name>` in the session's folder. The
  prompt goes to the agent only after that. The folder has a `.gitignore` for all of it, so Git
  and the session's changes don't show it. If the project has something of that name, the folder
  gets a number.
- The server decides about names and places, and accepts nothing else from a sandbox. If that
  can never work, the prompt is taken back and the history says why. Only what may pass by
  itself is tried again, such as a host that is away.

## Pictures

- The agent daemon recognizes PNG, JPEG, GIF and WebP by their contents. It makes them smaller
  where needed, to at most 2000 by 2000 pixels and 5 MB, which all services we know of take.
- A picture of more than 25 million pixels isn't opened, because that would take more memory
  than the daemon may use. Smaller ones wait for each other, because one can take almost half of
  it and all of a person's sessions share the daemon. OpenCode uses the same queue for pictures
  that an agent reads itself. The agent hears why it doesn't see one, and can make a smaller copy.
  The file in the sandbox is always the one that the person added.
- **A session has to survive a picture that the service refuses.** OpenCode sends the whole
  conversation in each turn, so one bad picture would end every later turn too. The daemon takes
  the pictures out, asks again at once, and says so in the conversation. If the service refuses
  that as well, it wasn't about them, and they come back.
- Claude Code keeps its own copy of the conversation, with the picture in it. OpenCode gives it a
  new copy once a message changed, so taking the picture out works there too. The daemon only has
  to tell OpenCode's hook that Anthropic refused the request, because the error doesn't say so.
- The daemon doesn't know which models can see. So nobody hears that before sending. The history
  says for each picture whether the AI was shown it, or why not.
- An iPhone turns its photos into JPEGs only for a page that names the kinds it takes. So the
  page has one choice for pictures and another one for any files.

## Only the person adds files

- Nothing that an agent, a sandbox or the server sends can make OpenCode read a file. It reads
  one after a paste, a drop or a command of the person.
- A terminal pastes the path of a file that is dropped on it. If a paste is nothing but the
  absolute paths of ordinary files, they become files at once. The prompt box says so and which
  key turns them back into text. Folders, devices and pipes stay text. So do network paths on
  Windows, which OpenCode doesn't even look up, because that would sign in there.
- Files that often hold secrets need a typed `yes`, because Enter may have been for the prompt.
  These are hidden files and folders, keys, key stores and `credentials` files. Where a link
  leads counts too.
- OpenCode reads a file when it is added, because a screenshot may be gone soon. It sends it
  only together with the prompt. The web page sends files at once, so that a phone doesn't have
  to wait later.
- OpenCode asks the system for a picture in the clipboard only when the person presses the key
  for that, or pastes and the terminal has nothing to paste. Over SSH it doesn't, because that
  is the clipboard of another computer.

## Consequences

- A prompt can have 10 files and 20 MB. Larger files go through the file explorer. Up to 100 MB
  of a person's files can wait. An upload that stands still for 30 seconds ends, and it starts
  over when it is sent again.
- Files that wait are also in backups of the database. They are encrypted there, and the 100 MB
  for each person keep that small.
- A file that arrives in the sandbox just as its prompt is taken back stays there until the
  session is deleted.
- Deleting a session deletes its files, with its folder.
- The history keeps the name and size of each file. Logs never have either, or any contents, and
  the audit log says nothing about files.
- Devices can now send files for their owner's prompts, but can't read any from the server.
  Apart from that, only a browser can move files, as before.
- An agent daemon ignores what it doesn't know, so an older one would start without the files and
  say nothing. That is why prompts with files go to an address of their own, which older daemons
  don't have. The server then takes the prompt back and says that the worker needs an update.
- A new encryption key takes back the prompts that wait with files, because nobody can read
  those files any more.
- The daemon remembers refused pictures only while it runs. After that, the service refuses them
  once more.
