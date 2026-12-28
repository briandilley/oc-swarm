-- What ended when a sandbox fell asleep, by name. Missing if its worker is too old to say. Goes
-- once the sandbox runs again.
ALTER TABLE sandboxes ADD COLUMN ended_programs text[];

-- Another number each time something else is wanted of a sandbox. Hosts repeat it, so that the
-- server knows whether what they say is from before that.
ALTER TABLE sandboxes ADD COLUMN wanted_number bigint NOT NULL DEFAULT 1;

CREATE FUNCTION count_wanted() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
    NEW.wanted_number := OLD.wanted_number + 1;
    RETURN NEW;
END $$;

CREATE TRIGGER count_wanted BEFORE UPDATE OF wanted ON sandboxes FOR EACH ROW
    WHEN (OLD.wanted IS DISTINCT FROM NEW.wanted) EXECUTE FUNCTION count_wanted();
