# Files pass through the server and are never run there

People look through the files of their sandboxes on the web page, download files and folders,
and upload files such as a screenshot or test data. Before this, Git was the only way in or
out, which doesn't work for a phone, or for anything that doesn't belong in a repository.

Changing, renaming, moving and deleting stay with the agent and the terminal, so that a
person and an agent don't overwrite each other's work here. Git stays the usual way to
exchange code.

**Nobody trusts these files.** They come from projects and agents, and they arrive at the
address where the person is signed in. If the browser ever opened one as a page there, its
code could do everything that the person can.

## How it works

- The sandbox helper does the work as the same user as the agent, so a person sees and
  changes exactly what their agent could. The server asks it over the
  [sandbox's connection](0013-separate-streams-for-sandbox-requests.md), one stream for each
  request.
- Contents go through the server in small parts. It never saves or logs them, or their
  names. A part is only read once the browser took the last one, so a slow phone holds up
  its own download and nothing else.
- The page gets text and draws it as text, also for HTML and SVG. It gets a picture only if
  its first bytes say that it is one of a few common kinds, and its size isn't too large.
  Everything else is only a download, which the browser saves without opening. The answers
  also tell the browser to run nothing in them and to show them on no other site.
- Characters that hide or reorder text are spelled out, in names and in contents.
- A folder is downloaded as one zip file, which the server writes while the files arrive.
  It has nothing from other disks, such as `/proc`, and follows no links. Names are changed
  where they would lead out of the folder or don't work on Windows or a Mac.
- Uploads go to a file with a name of its own next to the real place, and get their name
  only once they are complete. One that ends early is removed. If the sandbox itself ended,
  the next look at that folder or upload to it removes it.

## Nothing is missing without a word

- A page counts what is in a folder before the download, and names what can't be in the zip
  file. A note in the zip file says the same, with whatever changed while it was read.
- Hidden files can contain saved logins, above all in a
  [personal sandbox](0024-one-personal-sandbox-per-machine.md). They stay hidden until the
  person asks for them, and are left out of a download unless they include them. Both places
  say that they can contain logins.
- The size of a zip file isn't known when it starts, and not every browser notices if such
  a download was cut off. So the page also shows whether the server sent all of it. A zip
  file that was cut off can't be opened, because its list of files comes last.
- A link to a download has the `download` attribute, so the browser stays on the page. Without
  it, a refusal would replace the page, and WebKit ends uploads as soon as someone taps the link.
  The page then asks the server what became of the download, and shows why if it was refused.
  Some browsers save the refusal itself, so it is called `NOT DOWNLOADED.txt`.
- An upload never replaces a file that the person didn't see. If it changed since then, the
  page asks again.

## Consequences

- Only the owner of a sandbox can do any of this, and only from a browser. Administrators and
  devices can't. A running transfer ends as soon as the person signs out, loses access or
  resets the sandbox.
- A stopped sandbox has to start first, because its helper reads the files.
- There are limits, so that nobody fills the server or a host: 1 GB for an upload, 10 GB and
  100,000 files for a zip file, and three transfers at once for each person. The size of a
  zip file is counted by what is really sent, because a file can say that it is far larger
  than its disk. A transfer that doesn't go on for five minutes ends.
- Text is shown up to 1 MB, and pictures up to 20 MB and 50 megapixels.
- A prepared download only works for ten minutes, in the browser where the person prepared it.
- A cut-off transfer starts again from the beginning. For an upload, the page still has the file
  until the person leaves the files of the sandbox, so they don't have to choose it again. All of
  it may have arrived although the page heard nothing. So another attempt never repeats an earlier
  "Keep both" or "Replace", and asks if there is a file with this name.
