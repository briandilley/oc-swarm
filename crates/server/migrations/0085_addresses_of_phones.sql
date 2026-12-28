-- A hash of where the service for notifications finds the phone. The app names the same address for whoever
-- uses the swarm on that phone. Missing until the phone agrees on a key again, which it does every day.
ALTER TABLE phone_notifications ADD COLUMN address bytea;

CREATE INDEX phone_notifications_address ON phone_notifications (address);
