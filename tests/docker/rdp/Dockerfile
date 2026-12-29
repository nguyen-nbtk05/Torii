FROM debian:bookworm-slim

RUN apt-get update && \
    DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        xrdp \
        xorgxrdp \
        openbox \
        xterm \
        dbus-x11 \
        x11-xserver-utils \
        netcat-openbsd && \
    rm -rf /var/lib/apt/lists/* && \
    useradd -m -s /bin/bash labuser && \
    echo "labuser:torii-lab-password" | chpasswd && \
    (adduser xrdp ssl-cert || true) && \
    printf "#!/bin/sh\nxsetroot -solid '#3a6b4c'\nexec openbox-session\n" > /home/labuser/.xsession && \
    chown labuser:labuser /home/labuser/.xsession && \
    chmod 755 /home/labuser/.xsession && \
    mkdir -p /var/run/xrdp /run/dbus && \
    (test -s /etc/xrdp/rsakeys.ini || xrdp-keygen xrdp auto)

EXPOSE 3389

CMD ["/bin/sh", "-c", "rm -f /var/run/xrdp/xrdp*.pid && /usr/sbin/xrdp-sesman && exec /usr/sbin/xrdp --nodaemon"]
