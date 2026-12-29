# A new computer of someone who has Docker with Compose, and neither Git nor anything of the swarm. ./check-install makes
# the disk of a virtual machine of it.
FROM debian:stable-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
  bsdutils ca-certificates curl dbus docker-cli docker-compose docker.io e2fsprogs hostname initramfs-tools iproute2 procps sudo systemd \
  systemd-resolved systemd-sysv tmux "linux-image-cloud-$(dpkg --print-architecture)" \
  && mkdir -p /root/git/partial && apt-get install -y --no-install-recommends --download-only -o Dir::Cache::archives=/root/git git \
  && rm -rf /var/lib/apt/lists/*
RUN systemctl mask serial-getty@ttyS0.service serial-getty@ttyAMA0.service && systemctl enable systemd-networkd
RUN useradd --create-home --shell /bin/bash --groups docker,sudo alex && echo 'alex:correct horse' | chpasswd \
  && echo 'alex ALL=(ALL) NOPASSWD: ALL' > /etc/sudoers.d/no-password
# The first card leads to the stand-ins, and the second one to the other machines. Its last number says which it is.
RUN printf '%s\n' '[Match]' "$(printf 'MACAddress=52:54:00:00:00:0%s\n' 1 2 3 4 5 6 7 8 9)" '[Network]' 'DHCP=ipv4' \
    > /etc/systemd/network/10-internet.network \
  && for n in 1 2 3 4 5 6 7 8 9; do printf '%s\n' '[Match]' "MACAddress=52:54:00:00:01:0$n" '[Network]' \
    "Address=192.168.77.$n/24" > "/etc/systemd/network/20-link-$n.network"; done
COPY --chmod=755 obey.sh typing.sh /usr/local/sbin/
RUN printf '%s\n' '[Unit]' 'After=multi-user.target docker.service network-online.target' 'Wants=network-online.target' '[Service]' \
    'ExecStart=/usr/local/sbin/obey.sh' 'Restart=always' '[Install]' 'WantedBy=multi-user.target' \
    > /etc/systemd/system/obey.service && systemctl enable obey.service
COPY ca.crt /usr/local/share/ca-certificates/stand-ins.crt
RUN update-ca-certificates
