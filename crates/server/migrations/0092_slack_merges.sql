-- An administrator can also let the bot's agents merge their own pull requests.
ALTER TABLE slack_bot DROP CONSTRAINT slack_bot_code_check,
    ADD CONSTRAINT slack_bot_code_check CHECK (code IN ('read', 'pull_requests', 'merge'));
ALTER TABLE slack_settings DROP CONSTRAINT slack_settings_code_check,
    ADD CONSTRAINT slack_settings_code_check CHECK (code IN ('read', 'pull_requests', 'merge'));
