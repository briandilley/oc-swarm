-- What each host was to run before an administrator chose something else, so that they can go back.
ALTER TABLE hosts
    ADD COLUMN goes_back boolean NOT NULL DEFAULT false,
    -- Missing for the one that came with its worker.
    ADD COLUMN program_before bytea REFERENCES agent_programs;

-- Where each host can go back to. Only the program that would be left can say whether an older
-- OpenCode understands its conversations, because its build tried that. With the same OpenCode, only
-- our own part of the program changes.
CREATE VIEW ways_back AS
SELECT h.id, program_before AS program, before.label->>'openCode' AS open_code
FROM hosts h JOIN agent_programs w ON w.sha256 = wanted_program
    LEFT JOIN agent_programs b ON b.sha256 = program_before
    CROSS JOIN LATERAL (SELECT coalesce(b.label, own_program) AS label) before
WHERE goes_back AND NOT only_own_program AND before.label->>'source' <> w.label->>'source'
    AND (before.label->>'openCode' = w.label->>'openCode'
        OR w.label->'goesBackTo' ? (before.label->>'openCode'));
