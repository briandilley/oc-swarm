-- Whether agents are root in a machine's containers, so that they can install system packages. Only counts
-- for sandboxes that are made from now on.
ALTER TABLE machines ADD COLUMN root boolean NOT NULL DEFAULT true;

-- What a sandbox was made with. Those from before keep their ordinary user until someone resets them.
ALTER TABLE sandboxes ADD COLUMN root boolean NOT NULL DEFAULT false;
-- What it really has, as its host said last. Missing until it does, which older workers never do.
ALTER TABLE sandboxes ADD COLUMN has_root boolean;
-- Whether the host's worker knows any of this. Missing until it connects.
ALTER TABLE hosts ADD COLUMN tells_root boolean;
