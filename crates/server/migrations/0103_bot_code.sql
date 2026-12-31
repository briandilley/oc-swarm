-- A bot's app at GitHub. Unlike with people's own, the server has its key, because nobody signs in as the bot.
CREATE TABLE bot_apps (
    bot uuid PRIMARY KEY REFERENCES bots ON DELETE CASCADE,
    app text NOT NULL,
    client_id text NOT NULL,
    -- Both encrypted. Missing after the encryption key was replaced.
    private_key bytea,
    client_secret bytea,
    -- Whose app it is, and only their repositories can be used with it.
    owner text NOT NULL,
    is_organization boolean NOT NULL,
    -- Who the owner of the bot is at GitHub, by its own ID, because names change. The bot may never do more than
    -- they may. Missing until they have shown it, and the bot can't use any repository before that.
    person bigint,
    person_name text,
    -- Of its commits. GitHub only tells once the app is there, so it can be missing.
    author_id bigint,
    CHECK ((person IS NULL) = (person_name IS NULL))
);

-- People on their way back from GitHub.
CREATE TABLE bot_app_steps (
    state_hash bytea PRIMARY KEY,
    bot uuid NOT NULL REFERENCES bots ON DELETE CASCADE,
    -- Missing if this is a link for the owner of an organization, who may have no account here.
    sign_in_id uuid REFERENCES sign_ins ON DELETE CASCADE,
    -- Where the app has to be made with a link.
    organization text,
    -- The address of this server where the bot's owner began.
    server text,
    -- If they show who they are: what proves that they began it. Encrypted.
    verifier bytea,
    expires_at timestamptz NOT NULL,
    CHECK ((sign_in_id IS NULL) = (organization IS NOT NULL)),
    CHECK ((sign_in_id IS NULL) = (server IS NULL)),
    CHECK (organization IS NULL OR verifier IS NULL)
);
-- A new link ends the one before.
CREATE UNIQUE INDEX bot_app_links ON bot_app_steps (bot) WHERE sign_in_id IS NULL;

-- What a bot's agents may open, by GitHub's own ID, because names change.
CREATE TABLE bot_repositories (
    bot uuid NOT NULL REFERENCES bots ON DELETE CASCADE,
    id bigint NOT NULL,
    name text NOT NULL,
    private boolean NOT NULL,
    PRIMARY KEY (bot, id)
);

-- Those of a channel that has only some of them.
CREATE TABLE bot_channel_repositories (
    bot uuid NOT NULL,
    kind text NOT NULL DEFAULT 'channel' CHECK (kind = 'channel'),
    channel text NOT NULL,
    id bigint NOT NULL,
    PRIMARY KEY (bot, channel, id),
    FOREIGN KEY (bot, id) REFERENCES bot_repositories ON DELETE CASCADE,
    FOREIGN KEY (bot, kind, channel) REFERENCES bot_guests ON DELETE CASCADE
);

-- What each thread may open right now.
CREATE VIEW bot_thread_repositories AS
SELECT t.bot, t.channel, t.thread, r.id, r.name, r.private
FROM bot_threads t JOIN bot_repositories r USING (bot)
    LEFT JOIN bot_guests g ON g.bot = t.bot AND kind = 'channel' AND g.id = t.channel
WHERE own_repositories IS NOT TRUE OR EXISTS (SELECT 1 FROM bot_channel_repositories c
    WHERE c.bot = t.bot AND c.channel = t.channel AND c.id = r.id);

-- What a thread has opened. Stays when its sandbox is deleted, so that it can go on with its branch.
CREATE TABLE bot_work (
    bot uuid NOT NULL,
    channel text NOT NULL,
    thread text NOT NULL,
    repository bigint NOT NULL,
    name text NOT NULL,
    -- In the workspace.
    folder text NOT NULL,
    -- The only one that it can push.
    branch text NOT NULL,
    base text NOT NULL,
    pull_request bigint,
    PRIMARY KEY (bot, channel, thread, repository),
    UNIQUE (bot, channel, thread, folder),
    FOREIGN KEY (bot, channel, thread) REFERENCES bot_threads ON DELETE CASCADE
);

-- Someone in the thread has to press a button before each merge. The last question about each repository.
CREATE TABLE bot_merges (
    -- What its buttons have.
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    bot uuid NOT NULL,
    channel text NOT NULL,
    thread text NOT NULL,
    repository bigint NOT NULL,
    pull_request bigint NOT NULL,
    -- A yes is only for these, as people saw them.
    commit text NOT NULL,
    title text NOT NULL,
    base text NOT NULL,
    -- Whether the messages of all commits come along.
    keeps_messages boolean NOT NULL,
    -- Missing until the service has it, and once nobody can answer any more.
    message text,
    asked_at timestamptz NOT NULL DEFAULT now(),
    answered_at timestamptz,
    UNIQUE (bot, channel, thread, repository),
    FOREIGN KEY (bot, channel, thread, repository) REFERENCES bot_work ON DELETE CASCADE
);
