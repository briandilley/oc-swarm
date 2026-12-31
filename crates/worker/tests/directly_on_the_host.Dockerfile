# A small computer with systemd. `directly_on_the_host.rs` turns it into the disk of a virtual machine.
FROM alpine:3.20 AS alpine

FROM debian:stable-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
  dbus e2fsprogs git initramfs-tools openssh-client procps systemd systemd-sysv util-linux zstd \
  "linux-image-cloud-$(dpkg --print-architecture)" && rm -rf /var/lib/apt/lists/*
RUN systemctl mask serial-getty@ttyS0.service serial-getty@ttyAMA0.service
# The tests expect Alpine's tools, which agents and people find first. Terminals would prefer bash. Commands of ours
# look in the system's folders first, and Debian's ps only lists what has the same terminal.
COPY --from=alpine /bin/busybox /usr/local/bin/busybox
COPY --from=alpine /lib/ld-musl-* /lib/
RUN /usr/local/bin/busybox --install -s /usr/local/bin && rm /bin/bash /usr/bin/ps
# Runs the tests, writes what they say to the second disk, and turns the computer off.
RUN printf '%s\n' '[Unit]' 'After=multi-user.target' '[Service]' 'Type=oneshot' \
    'ExecStart=/bin/sh /tests/run' '[Install]' 'WantedBy=multi-user.target' \
    > /etc/systemd/system/tests.service && systemctl enable tests.service
