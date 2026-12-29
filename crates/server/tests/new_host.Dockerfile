# A new computer with only Docker and Git, and the swarm's server besides, because it has no network.
# Tests turn it into the disk of a virtual machine.
FROM debian:stable-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
  ca-certificates curl dbus docker-buildx docker-cli docker.io e2fsprogs git initramfs-tools iproute2 jq postgresql procps sudo \
  systemd systemd-sysv util-linux zstd "linux-image-cloud-$(dpkg --print-architecture)" && rm -rf /var/lib/apt/lists/*
RUN systemctl mask serial-getty@ttyS0.service serial-getty@ttyAMA0.service
RUN useradd --create-home --shell /bin/bash --groups docker alex \
  && echo 'alex ALL=(ALL) NOPASSWD: ALL' > /etc/sudoers.d/alex
# Runs the tests, writes what they say to the second disk, and turns the computer off.
RUN printf '%s\n' '[Unit]' 'After=multi-user.target' '[Service]' 'Type=oneshot' \
    'ExecStart=/bin/sh /tests/run' '[Install]' 'WantedBy=multi-user.target' \
    > /etc/systemd/system/tests.service && systemctl enable tests.service
