-- What the device called itself that added an AI connection. NULL if its owner added it in a
-- browser. It stays when the device is signed out, so that they can still tell.
ALTER TABLE ai_connections ADD COLUMN device text;
