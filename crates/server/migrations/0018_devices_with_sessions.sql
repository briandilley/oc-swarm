-- Devices can now work with a person's sessions and AI connections. Nobody agreed to that
-- when they approved the ones from before, so those must be approved again.
DELETE FROM sign_ins WHERE device IS NOT NULL;
DELETE FROM device_requests;
