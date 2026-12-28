-- Sessions on hosts use shared models too. For that, everyone has one AI connection to all of
-- theirs, which nobody can rename or disconnect. It has no address and no key. The model of such a
-- session is the shared model's ID, so another name changes nothing.
ALTER TABLE ai_connections
    DROP CONSTRAINT ai_connections_provider_check,
    ADD CONSTRAINT ai_connections_provider_check CHECK (
        provider IN ('anthropic', 'openai', 'openrouter', 'compatible', 'claude-plan',
            'chatgpt-plan', 'shared')),
    DROP CONSTRAINT ai_connections_plan_check,
    ADD CONSTRAINT ai_connections_plan_check CHECK (
        (provider IN ('claude-plan', 'chatgpt-plan')) = (agent_id IS NOT NULL)
        AND (provider IN ('claude-plan', 'chatgpt-plan', 'shared')) = (api_key IS NULL));

-- Someone may have given one of their own the same name.
DROP INDEX ai_connections_name;
CREATE UNIQUE INDEX ai_connections_name ON ai_connections (owner_id, lower(name))
    WHERE provider NOT IN ('claude-plan', 'shared');
CREATE UNIQUE INDEX ai_connections_shared ON ai_connections (owner_id) WHERE provider = 'shared';

CREATE FUNCTION connect_shared_models() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO ai_connections (id, owner_id, name, provider)
    VALUES (gen_random_uuid(), NEW.id, 'Shared local models', 'shared');
    RETURN NULL;
END $$;
CREATE TRIGGER connect_shared_models AFTER INSERT ON users
    FOR EACH ROW EXECUTE FUNCTION connect_shared_models();
INSERT INTO ai_connections (id, owner_id, name, provider)
SELECT gen_random_uuid(), id, 'Shared local models', 'shared' FROM users;

-- What each person knows a shared model by that they chose. Once they can't use it any more, their
-- sessions and numbers still say this, and nothing of what it is called later.
CREATE TABLE known_models (
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    -- It may be gone.
    model_id uuid NOT NULL,
    name text NOT NULL,
    PRIMARY KEY (user_id, model_id)
);
CREATE FUNCTION know_model(person uuid, chosen text) RETURNS void LANGUAGE sql AS $$
    INSERT INTO known_models AS known (user_id, model_id, name)
    SELECT person, id, name FROM shared_models WHERE id::text = chosen
        AND EXISTS (SELECT 1 FROM model_users WHERE model_id = id AND user_id = person)
    ON CONFLICT (user_id, model_id) DO UPDATE SET name = excluded.name
        WHERE known.name <> excluded.name
$$;
CREATE FUNCTION know_model_of_session() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM know_model(NEW.owner_id, NEW.model);
    RETURN NULL;
END $$;
CREATE TRIGGER know_model AFTER INSERT OR UPDATE OF model ON sessions
    FOR EACH ROW EXECUTE FUNCTION know_model_of_session();
CREATE FUNCTION know_next_model() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM know_model(owner_id, NEW.model) FROM sessions WHERE id = NEW.session_id;
    RETURN NULL;
END $$;
CREATE TRIGGER know_model AFTER INSERT OR UPDATE OF model ON next_models
    FOR EACH ROW EXECUTE FUNCTION know_next_model();
CREATE FUNCTION know_model_of_task() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM know_model(owner_id, NEW.model)
    FROM delegation_versions v JOIN delegations d ON d.id = delegation_id WHERE v.id = NEW.version_id;
    RETURN NULL;
END $$;
CREATE TRIGGER know_model AFTER INSERT ON delegation_tasks
    FOR EACH ROW EXECUTE FUNCTION know_model_of_task();
CREATE FUNCTION rename_known_model() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE known_models k SET name = NEW.name WHERE model_id = NEW.id
        AND EXISTS (SELECT 1 FROM model_users u WHERE u.model_id = NEW.id AND u.user_id = k.user_id);
    RETURN NULL;
END $$;
CREATE TRIGGER rename_known_model AFTER UPDATE OF name ON shared_models
    FOR EACH ROW EXECUTE FUNCTION rename_known_model();

-- What to call a model that someone chose. Anyone can use any text as the name of a model, so the
-- ID of one that they never had stays as it is, like one that doesn't exist.
CREATE FUNCTION shown_model(person uuid, chosen text) RETURNS text LANGUAGE sql STABLE AS $$
    SELECT coalesce((
        -- It may have another name since they lost it, and then they may have got it back.
        SELECT CASE WHEN s.name <> k.name AND EXISTS (
                SELECT 1 FROM model_users u WHERE u.model_id = k.model_id AND u.user_id = person)
            THEN s.name ELSE k.name END
        FROM known_models k LEFT JOIN shared_models s ON s.id = k.model_id
        WHERE k.user_id = person AND k.model_id::text = chosen), chosen)
$$;

-- Which shared models someone's agents may use right now. Without tools, they could do nothing.
CREATE VIEW agent_models AS
SELECT model_id, model_id::text AS model, user_id
FROM model_users JOIN shared_models s ON s.id = model_id WHERE tools;

-- Whether the host's worker lets its agent daemons ask them. Missing until it connects again.
ALTER TABLE hosts ADD COLUMN agents_use_models boolean;
