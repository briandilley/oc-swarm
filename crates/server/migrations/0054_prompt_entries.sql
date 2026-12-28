-- The entry of a prompt in the conversation, by which its device recognizes it there. Empty for
-- prompts from before.
ALTER TABLE prompt_ids ADD COLUMN entry_id text;
