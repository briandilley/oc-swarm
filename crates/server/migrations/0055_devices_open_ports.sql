-- Devices can open ports of sandboxes on their computer from now on, and the page where people
-- approve them says so. Nobody agreed to it for the devices from before, so those must be approved
-- again.
DELETE FROM sign_ins WHERE device IS NOT NULL;
DELETE FROM device_requests;
