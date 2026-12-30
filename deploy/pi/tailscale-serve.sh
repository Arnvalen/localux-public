#!/usr/bin/env bash
# Publie Localux dans le tailnet, jamais sur Internet (pas de Funnel) :
#   https://<machine>.<tailnet>.ts.net  ->  https://127.0.0.1:8443 (Localux, jeton toujours exigé).
# Certificat Let's Encrypt fourni et renouvelé par Tailscale ; publication persistante (--bg).
#   .\scripts\pi-run.ps1 deploy\pi\tailscale-serve.sh
set -euo pipefail

if ! tailscale status >/dev/null 2>&1; then
    echo "Le Pi n'est pas connecté au tailnet : lancer d'abord « sudo tailscale login … » (docs/DEPLOY.md)." >&2
    exit 1
fi
if ! curl -fsS --max-time 3 --cacert /var/lib/localux/tls/ca.crt https://localhost:8443/api/health >/dev/null; then
    echo "Localux ne répond pas sur https://localhost:8443 : rien n'est publié." >&2
    exit 1
fi

# 127.0.0.1 plutôt que localhost : Localux n'écoute qu'en IPv4. « https+insecure » : Tailscale ne vérifie
# pas le certificat de Localux (CA locale) ; la liaison ne quitte pas le Pi.
tailscale serve --bg https+insecure://127.0.0.1:8443
tailscale serve status
