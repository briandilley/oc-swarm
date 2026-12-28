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

-- What people called each model last. Sessions and numbers still say it after the model is gone.
CREATE TABLE shared_model_names (
    -- As sessions have it.
    model text PRIMARY KEY,
    name text NOT NULL
);
CREATE FUNCTION keep_model_name() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO shared_model_names (model, name) VALUES (NEW.id::text, NEW.name)
    ON CONFLICT (model) DO UPDATE SET name = excluded.name;
    RETURN NULL;
END $$;
CREATE TRIGGER keep_model_name AFTER INSERT OR UPDATE OF name ON shared_models
    FOR EACH ROW EXECUTE FUNCTION keep_model_name();
INSERT INTO shared_model_names (model, name) SELECT id::text, name FROM shared_models;

-- What to call the model of a session.
CREATE FUNCTION shown_model(chosen text) RETURNS text LANGUAGE sql STABLE AS $$
    SELECT coalesce((SELECT name FROM shared_model_names WHERE model = chosen), chosen)
$$;

-- Which shared models someone's agents may use right now. Without tools, they could do nothing.
CREATE VIEW agent_models AS
SELECT model_id, model_id::text AS model, user_id
FROM model_users JOIN shared_models s ON s.id = model_id WHERE tools;

-- Whether the host's worker lets its agent daemons ask them. Missing until it connects again.
ALTER TABLE hosts ADD COLUMN agents_use_models boolean;
