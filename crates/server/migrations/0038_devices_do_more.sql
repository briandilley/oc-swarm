-- Devices can soon put files into sandboxes, add AI connections, sign in to AI plans, and share
-- MCP servers with agents. The page where people approve them says all of that from now on.
-- Nobody agreed to it for the devices from before, so those must be approved again, once for
-- all four.
DELETE FROM sign_ins WHERE device IS NOT NULL;
DELETE FROM device_requests;
