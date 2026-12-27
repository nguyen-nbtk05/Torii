FROM alpine:3.21

RUN apk add --no-cache openssh-server openssh-client bash && \
    adduser -D -s /bin/sh labuser && \
    echo "labuser:torii-lab-password" | chpasswd && \
    mkdir -p /home/labuser/.ssh /var/run/sshd && \
    chown -R labuser:labuser /home/labuser/.ssh && \
    chmod 700 /home/labuser/.ssh && \
    ssh-keygen -A && \
    mkdir -p /etc/ssh/sshd_config.d && \
    printf "PasswordAuthentication yes\nAllowTcpForwarding yes\nPermitRootLogin no\nSubsystem sftp internal-sftp\n" > /etc/ssh/sshd_config.d/lab.conf

EXPOSE 22
CMD ["/usr/sbin/sshd", "-D", "-e"]
