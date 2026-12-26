FROM alpine:3.21

RUN apk add --no-cache openssh-server openssh-client bash && \
    adduser -D -s /bin/sh labuser && \
    echo "labuser:torii-lab-password" | chpasswd && \
    mkdir -p /home/labuser/.ssh /var/run/sshd && \
    chown -R labuser:labuser /home/labuser/.ssh && \
    chmod 700 /home/labuser/.ssh && \
    ssh-keygen -A && \
    sed -i 's/#PasswordAuthentication yes/PasswordAuthentication yes/' /etc/ssh/sshd_config && \
    sed -i 's/#AllowTcpForwarding yes/AllowTcpForwarding yes/' /etc/ssh/sshd_config && \
    sed -i 's/#PermitRootLogin prohibit-password/PermitRootLogin no/' /etc/ssh/sshd_config

EXPOSE 22
CMD ["/usr/sbin/sshd", "-D", "-e"]
