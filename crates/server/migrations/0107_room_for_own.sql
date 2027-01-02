-- A sandbox also goes to sleep if another session of its owner needs its place. Which one, for as long as it
-- sleeps, see `asleep_since`. That session may be deleted meanwhile, and the reason stays.
ALTER TABLE sandboxes ADD COLUMN slept_for uuid;
