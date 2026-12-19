#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Issues the TLS certificate edge-http serves for the configured domain.
#
#   domain = "localhost"  makes the self-signed development certificate (make-dev-certificate).
#   a real domain         renews through certbot's HTTP-01 webroot: edge-http serves
#                         /.well-known/acme-challenge/<token> from [tls] acme_webroot on its plain
#                         HTTP listener, so renewal needs no downtime. See README, "TLS certificate".
#
# Usage: issue-cert.sh [config]   (default config/edge.toml)
set -euo pipefail

readonly EXIT_USAGE=2

root="${ISSUE_CERT_ROOT:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
read -r -a edge_http <<< "${ISSUE_CERT_EDGE_HTTP:-cargo run --release -p edge-http --}"
certbot="${ISSUE_CERT_CERTBOT:-certbot}"
# certbot writes its account and certificates under /etc/letsencrypt, which only root may change:
# a normal user runs it through this command (empty: run it as is).
read -r -a run_as_root <<< "${ISSUE_CERT_SUDO-sudo}"

config="${1:-config/edge.toml}"
if [[ -z "$config" ]]; then
  echo "usage: issue-cert.sh [config]" >&2
  exit "$EXIT_USAGE"
fi

cd "$root"
if [[ "$config" != /* ]]; then
  config="$PWD/$config"
fi
if [[ ! -f "$config" ]]; then
  echo "no config file: $config" >&2
  exit "$EXIT_USAGE"
fi

# The community domain; the certificate covers login.<domain> and game.<domain>.
domain="$(sed -nE 's/^[[:space:]]*domain[[:space:]]*=[[:space:]]*"([^"]*)".*/\1/p' "$config" | head -1)"
if [[ -z "$domain" ]]; then
  echo "no domain in $config" >&2
  exit "$EXIT_USAGE"
fi

if [[ "$domain" == "localhost" ]]; then
  echo "domain is localhost: making the self-signed development certificate"
  exec "${edge_http[@]}" --config "$config" make-dev-certificate
fi

# A real domain: certbot's HTTP-01 webroot renewal. edge-http must be running to serve the
# challenge files from the webroot.
webroot="$(sed -nE 's/^[[:space:]]*acme_webroot[[:space:]]*=[[:space:]]*"([^"]*)".*/\1/p' "$config" | head -1)"
if [[ -z "$webroot" ]]; then
  echo "[tls] acme_webroot is not set in $config; set it to the folder certbot serves" >&2
  exit "$EXIT_USAGE"
fi
if ! command -v "$certbot" >/dev/null 2>&1; then
  echo "certbot is not installed; install it first (for example: apt install certbot)" >&2
  exit "$EXIT_USAGE"
fi
if [[ ! -d "$webroot" ]]; then
  echo "acme_webroot $webroot does not exist" >&2
  exit "$EXIT_USAGE"
fi
if [[ "$EUID" -eq 0 ]]; then
  run_as_root=()
fi
if [[ "${#run_as_root[@]}" -gt 0 ]] && ! command -v "${run_as_root[0]}" >/dev/null 2>&1; then
  echo "certbot needs root (administrator on Windows) and ${run_as_root[0]} is not here;" \
    "run it elevated as README \"TLS certificate\" shows" >&2
  exit "$EXIT_USAGE"
fi

exec "${run_as_root[@]}" "$certbot" certonly --webroot -w "$webroot" \
  -d "login.$domain" -d "game.$domain"
