-- Administrators can let phones connect without encryption, in a private network and without a domain.
-- Anyone there can read along, so nobody can unless an administrator wants that.
ALTER TABLE installation ADD COLUMN allows_unencrypted_phones boolean NOT NULL DEFAULT false;

-- A phone that was added like that. Others may have read its token, so it only works without encryption,
-- and the tokens of all others only with it.
ALTER TABLE sign_ins ADD COLUMN unencrypted boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT only_phones_are_unencrypted CHECK (phone OR NOT unencrypted);

-- As before, with the column that came since.
CREATE OR REPLACE VIEW current_sign_ins AS
SELECT * FROM sign_ins
WHERE CASE WHEN device IS NULL
    THEN created_at > now() - interval '30 days' AND last_used_at > now() - interval '7 days'
    ELSE last_used_at > now() - interval '30 days'
END;
