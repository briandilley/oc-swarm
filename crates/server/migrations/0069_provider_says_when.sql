-- Whether the provider said when someone last proved to it who they are, the last time that the
-- server asked for that. NULL until then.
ALTER TABLE sign_in_provider ADD COLUMN says_when boolean;
