-- OpenCode Mobile on someone's phone, which uses the swarm as if it were a computer. It is a device
-- with a name like others, but its token works for nothing that those can do, and theirs not for this.
ALTER TABLE sign_ins ADD COLUMN phone boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT phones_have_a_name CHECK (device IS NOT NULL OR NOT phone);

-- As before, with the columns that came since.
CREATE OR REPLACE VIEW current_sign_ins AS
SELECT * FROM sign_ins
WHERE CASE WHEN device IS NULL
    THEN created_at > now() - interval '30 days' AND last_used_at > now() - interval '7 days'
    ELSE last_used_at > now() - interval '30 days'
END;
