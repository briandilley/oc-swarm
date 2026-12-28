# Lets people put their own programs in place, without being root.
FROM alpine:3.20
RUN chmod a+w /usr/local/bin
