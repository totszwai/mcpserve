#!/bin/sh
# First start: write a config that listens on all interfaces, protected by a token.
set -eu
config=/data/config.toml
if [ ! -f "$config" ]; then
    token="${MCPSERVE_TOKEN:-$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')}"
    # The token goes into config.toml and the settings URL (?t=...), so keep it TOML- and URL-safe.
    case "$token" in
        *[!A-Za-z0-9._~-]*) echo "mcpserve: MCPSERVE_TOKEN may only use letters, digits, '.', '_', '~' and '-'" >&2; exit 1 ;;
    esac
    cat > "$config" <<EOF
# mcpserve config. See https://github.com/totszwai/mcpserve
[server]
bind = "0.0.0.0:39017"
token = "$token"
EOF
    echo "mcpserve: wrote $config" >&2
fi
exec mcpserve --config "$config" "$@"
