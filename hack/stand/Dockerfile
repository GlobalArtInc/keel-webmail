FROM mirror.gcr.io/library/debian:13-slim

RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      ca-certificates curl dovecot-imapd iproute2 jq postfix procps socat util-linux \
 && rm -rf /var/lib/apt/lists/*

RUN useradd --system --user-group --no-create-home --shell /usr/sbin/nologin keel-webmail \
 && useradd --system --user-group --home-dir /var/vmail --create-home --shell /usr/sbin/nologin vmail

RUN sed -i 's/^!include auth-system/#&/' /etc/dovecot/conf.d/10-auth.conf

COPY main.cf /etc/postfix/main.cf
RUN postconf -MX smtp/inet \
 && postconf -Me 'keel-webmail/unix=keel-webmail unix - n n - 10 smtpd' \
 && postconf -Pe keel-webmail/unix/smtpd_sasl_auth_enable=yes \
      keel-webmail/unix/smtpd_sasl_type=dovecot \
      keel-webmail/unix/smtpd_sasl_path=private/auth \
      keel-webmail/unix/smtpd_tls_security_level=none \
      keel-webmail/unix/smtpd_tls_auth_only=no \
      keel-webmail/unix/smtpd_client_restrictions=permit_sasl_authenticated,reject \
      keel-webmail/unix/smtpd_relay_restrictions=permit_sasl_authenticated,reject \
      keel-webmail/unix/smtpd_sender_restrictions=reject_authenticated_sender_login_mismatch \
 && install -d -m 0700 -o postfix -g root /var/spool/postfix/private \
 && postconf -F '*/*/chroot = n' \
 && postconf -e "virtual_uid_maps = static:$(id -u vmail)" "virtual_gid_maps = static:$(id -g vmail)"

COPY dovecot.conf /etc/dovecot/conf.d/90-stand.conf
COPY stand.sh /stand/stand.sh
COPY letters /stand/letters

CMD ["/stand/stand.sh"]
