-- What an Android phone wants to hear of: every session of its person, or only questions in them. Missing
-- for iPhones, which name each session.
ALTER TABLE phone_notifications ADD COLUMN level text CHECK (level IN ('all', 'attention'));

-- Those that an Android phone doesn't want to hear of, by their ID in the app.
CREATE TABLE phone_muted_sessions (
    sign_in_id uuid NOT NULL REFERENCES phone_notifications ON DELETE CASCADE,
    app_session text NOT NULL,
    PRIMARY KEY (sign_in_id, app_session)
);
