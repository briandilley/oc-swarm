-- Many AI services that people run themselves need no key. Then there is none to save, and none to
-- take out of what agents say. Only compatible services can be like that.
ALTER TABLE ai_connections
    DROP CONSTRAINT ai_connections_plan_check,
    ADD CONSTRAINT ai_connections_plan_check CHECK (
        (provider IN ('claude-plan', 'chatgpt-plan')) = (agent_id IS NOT NULL)
        AND CASE WHEN provider IN ('claude-plan', 'chatgpt-plan', 'shared') THEN api_key IS NULL
            ELSE api_key IS NOT NULL OR provider = 'compatible' END);
