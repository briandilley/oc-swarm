# A small computer with systemd. Tests turn it into the disk of a virtual machine.
FROM debian:stable-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
  dbus e2fsprogs initramfs-tools perl procps systemd systemd-sysv util-linux zstd \
  "linux-image-cloud-$(dpkg --print-architecture)" && rm -rf /var/lib/apt/lists/*
RUN systemctl mask serial-getty@ttyS0.service serial-getty@ttyAMA0.service
# Runs the tests, writes what they say to the second disk, and turns the computer off.
RUN printf '%s\n' '[Unit]' 'After=multi-user.target' '[Service]' 'Type=oneshot' \
    'ExecStart=/bin/sh /tests/run' '[Install]' 'WantedBy=multi-user.target' \
    > /etc/systemd/system/tests.service && systemctl enable tests.service
