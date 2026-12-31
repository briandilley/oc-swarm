-- The contents of files that wait are in a folder of the server from now on, under the name of their
-- attempt. When it starts, it moves what is still in prompt_file_parts. After that, the table stays empty.

-- Until when a file without a prompt waits. A slow upload can take longer than an hour by itself, so
-- when it began says too little.
ALTER TABLE prompt_files
    ADD COLUMN waits_until timestamptz NOT NULL DEFAULT now() + interval '1 hour';
UPDATE prompt_files SET waits_until = created_at + interval '1 hour';
ALTER TABLE prompt_files DROP COLUMN created_at;
