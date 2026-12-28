-- Why no program can run for this person, neither a new one nor the one from before. Administrators
-- hear of it whatever the host should run. Empty if one can, or if nobody has tried yet.
ALTER TABLE agents ADD COLUMN cant_start text NOT NULL DEFAULT '';
