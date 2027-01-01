FROM mirror.gcr.io/library/debian:13-slim

RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl dovecot-imapd iproute2 jq perl procps strace util-linux \
 && rm -rf /var/lib/apt/lists/*

RUN useradd --system --user-group --no-create-home --shell /usr/sbin/nologin keel-webmail \
 && useradd --system --user-group --home-dir /var/vmail --create-home --shell /usr/sbin/nologin vmail

RUN sed -i 's/^!include auth-system/#&/' /etc/dovecot/conf.d/10-auth.conf

COPY dovecot.conf /etc/dovecot/conf.d/90-stand.conf
COPY probe.pl /stand/probe.pl
COPY stand.sh /stand/stand.sh

CMD ["/stand/stand.sh"]
