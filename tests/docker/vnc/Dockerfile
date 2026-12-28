FROM debian:bookworm-slim

RUN apt-get update && \
    DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        tigervnc-standalone-server \
        tigervnc-common \
        tigervnc-tools \
        openbox \
        xterm \
        x11-xserver-utils \
        netcat-openbsd && \
    rm -rf /var/lib/apt/lists/* && \
    useradd -m -s /bin/bash labuser && \
    mkdir -p /home/labuser/.vnc && \
    printf "torii-vnc\n" | vncpasswd -f > /home/labuser/.vnc/passwd && \
    chmod 600 /home/labuser/.vnc/passwd && \
    chown -R labuser:labuser /home/labuser/.vnc

USER labuser
EXPOSE 5900

CMD ["/bin/sh", "-c", "Xtigervnc :0 -rfbport 5900 -rfbauth /home/labuser/.vnc/passwd -AlwaysShared -localhost no -geometry 1024x768 -depth 24 & VNC_PID=$!; sleep 1; DISPLAY=:0 xsetroot -solid '#2b5b84'; DISPLAY=:0 openbox & wait $VNC_PID"]
