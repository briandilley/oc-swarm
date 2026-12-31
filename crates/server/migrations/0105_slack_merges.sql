-- An administrator can also let the bot's agents merge their own pull requests.
ALTER TABLE slack_bot DROP CONSTRAINT slack_bot_code_check,
    ADD CONSTRAINT slack_bot_code_check CHECK (code IN ('read', 'pull_requests', 'merge'));
ALTER TABLE slack_settings DROP CONSTRAINT slack_settings_code_check,
    ADD CONSTRAINT slack_settings_code_check CHECK (code IN ('read', 'pull_requests', 'merge'));

-- Someone in the thread has to press a button before each merge. The last question about each repository.
CREATE TABLE slack_merges (
    -- What its buttons have.
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    channel text NOT NULL,
    thread text NOT NULL,
    repository bigint NOT NULL,
    pull_request bigint NOT NULL,
    -- A yes is only for these three, as people saw them.
    commit text NOT NULL,
    title text NOT NULL,
    base text NOT NULL,
    -- Missing until Slack has it, and once nobody can answer any more.
    message text,
    asked_at timestamptz NOT NULL DEFAULT now(),
    answered_at timestamptz,
    UNIQUE (channel, thread, repository),
    FOREIGN KEY (channel, thread, repository) REFERENCES slack_work ON DELETE CASCADE
);
