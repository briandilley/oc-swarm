-- Notifications on phones, which arrive through a service of the app's maker. The secret has the key that
-- only the phone has besides us, and where the service finds the phone. Both end with its sign-in.
CREATE TABLE phone_notifications (
    sign_in_id uuid PRIMARY KEY REFERENCES sign_ins ON DELETE CASCADE,
    secret bytea NOT NULL,
    -- A hash of the random ID that the app has for itself here. It stays the same if someone else uses the
    -- swarm on that phone.
    app bytea NOT NULL
);

CREATE INDEX phone_notifications_app ON phone_notifications (app);

-- What a phone wants to hear of: everything in a session, or only how its own last prompt there goes on.
-- The app's own ID, because it can come before ours.
CREATE TABLE phone_sessions (
    sign_in_id uuid NOT NULL REFERENCES sign_ins ON DELETE CASCADE,
    app_session text NOT NULL,
    always boolean NOT NULL,
    PRIMARY KEY (sign_in_id, app_session)
);

-- The ID in the app, for sessions that began on a phone. Others have one that follows from ours.
ALTER TABLE sessions ADD COLUMN app_session text;

-- Administrators can turn them off for everyone.
ALTER TABLE installation ADD COLUMN notifies_phones boolean NOT NULL DEFAULT true;
