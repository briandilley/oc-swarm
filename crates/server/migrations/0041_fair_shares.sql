-- How many sandboxes may exist on a machine, running or not. NULL means no limit.
ALTER TABLE machines
    ADD COLUMN max_sandboxes integer CHECK (max_sandboxes >= 0),
    ADD CHECK (max_running <= max_sandboxes);

-- How many of them each person may have, and run at once. Everyone starts with this: room for
-- a separate sandbox for code that they don't trust, next to their personal one.
ALTER TABLE machines
    ADD COLUMN person_sandboxes integer NOT NULL DEFAULT 2, ADD COLUMN person_running integer NOT NULL DEFAULT 1,
    ADD CHECK (person_running BETWEEN 0 AND person_sandboxes);

-- People who may have more or less than that. It stays when they lose access.
CREATE TABLE machine_exceptions (
    machine_id uuid NOT NULL REFERENCES machines ON DELETE CASCADE,
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    sandboxes integer NOT NULL,
    running integer NOT NULL CHECK (running BETWEEN 0 AND sandboxes),
    PRIMARY KEY (machine_id, user_id)
);

CREATE INDEX machine_exceptions_user ON machine_exceptions (user_id);

-- Whoever has more by now may keep it, and run all of it as before.
INSERT INTO machine_exceptions
SELECT m.id, owner_id, greatest(count(*), person_sandboxes), greatest(count(*), person_running)
FROM sandboxes s JOIN machines m ON m.id = machine_id
WHERE wanted <> 'deleted'
GROUP BY m.id, owner_id
HAVING count(*) > least(person_sandboxes, person_running);
