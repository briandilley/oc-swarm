-- The app at GitHub that belongs to the bot in Slack. Unlike with people's own, the server has its key,
-- because nobody signs in as the bot.
CREATE TABLE slack_github (
    only_row boolean PRIMARY KEY DEFAULT true REFERENCES slack_bot ON DELETE CASCADE CHECK (only_row),
    app text NOT NULL,
    client_id text NOT NULL,
    -- Encrypted. Missing after the encryption key was replaced.
    private_key bytea,
    -- Whose app it is, and only their repositories can be used with it.
    owner text NOT NULL,
    is_organization boolean NOT NULL,
    -- Of its commits. GitHub only tells once the app is there, so it can be missing.
    author_id bigint
);

-- Administrators on their way back from GitHub with a new app.
CREATE TABLE slack_github_steps (
    state_hash bytea PRIMARY KEY,
    sign_in_id uuid NOT NULL REFERENCES sign_ins ON DELETE CASCADE,
    expires_at timestamptz NOT NULL
);

ALTER TABLE slack_bot ADD COLUMN code text NOT NULL DEFAULT 'pull_requests'
    CHECK (code IN ('read', 'pull_requests'));

-- What a channel's agents may open, by GitHub's own ID, because names change.
CREATE TABLE slack_repositories (
    channel text NOT NULL REFERENCES slack_channels ON DELETE CASCADE,
    id bigint NOT NULL,
    name text NOT NULL,
    private boolean NOT NULL,
    PRIMARY KEY (channel, id)
);

-- What a thread has opened. Stays when its sandbox is deleted, so that it can go on with its branch.
CREATE TABLE slack_work (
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
    PRIMARY KEY (channel, thread, repository),
    UNIQUE (channel, thread, folder),
    FOREIGN KEY (channel, thread) REFERENCES slack_threads ON DELETE CASCADE
);
