-- What a device calls itself. NULL for a browser.
ALTER TABLE sign_ins ADD COLUMN device text;

-- Browsers stay signed in for a week unused, or 30 days in total. Devices only end
-- after 30 days unused, so that people set them up once.
CREATE OR REPLACE VIEW current_sign_ins AS
SELECT * FROM sign_ins
WHERE CASE WHEN device IS NULL
    THEN created_at > now() - interval '30 days' AND last_used_at > now() - interval '7 days'
    ELSE last_used_at > now() - interval '30 days'
END;

-- Devices that wait for someone to approve them. Like for sign-ins, there are only
-- hashes: of the short code that the person types, and of the long secret that the
-- device asks with.
CREATE TABLE device_requests (
    secret_hash bytea PRIMARY KEY,
    code_hash bytea NOT NULL UNIQUE,
    name text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    refused boolean NOT NULL DEFAULT false,
    -- The browser where it was approved. If that sign-in ends before the device has
    -- its token, for example with a new password, so does the approval.
    approved_by uuid REFERENCES sign_ins ON DELETE CASCADE
);

-- Counts the wrong codes that each person entered lately.
CREATE TABLE wrong_device_codes (
    user_id uuid PRIMARY KEY REFERENCES users ON DELETE CASCADE,
    count integer NOT NULL,
    since timestamptz NOT NULL DEFAULT now()
);
