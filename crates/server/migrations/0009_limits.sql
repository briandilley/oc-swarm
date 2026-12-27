-- What sandboxes may take together, on a whole host and on one machine. NULL means
-- no limit. Running sandboxes count with everything they may use.
ALTER TABLE hosts
    ADD COLUMN max_running integer CHECK (max_running >= 0),
    ADD COLUMN max_cpu_millis integer CHECK (max_cpu_millis >= 0),
    ADD COLUMN max_memory_mb integer CHECK (max_memory_mb >= 0),
    ADD COLUMN max_storage_mb integer CHECK (max_storage_mb >= 0);
ALTER TABLE machines
    ADD COLUMN max_running integer CHECK (max_running >= 0),
    ADD COLUMN max_cpu_millis integer CHECK (max_cpu_millis >= 0),
    ADD COLUMN max_memory_mb integer CHECK (max_memory_mb >= 0),
    ADD COLUMN max_storage_mb integer CHECK (max_storage_mb >= 0);
