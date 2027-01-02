#!/bin/sh
# First start: write a config that listens on all interfaces, protected by a token.
set -eu
config=/data/config.toml
if [ ! -f "$config" ]; then
    token="${MCPSERVE_TOKEN:-$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')}"
    admin_token="${MCPSERVE_ADMIN_TOKEN:-}"
    # The tokens go into config.toml (and the admin token into the settings
    # URL), so keep them TOML- and URL-safe, and at least 32 characters.
    for value in "$token" "$admin_token"; do
        case "$value" in
            *[!A-Za-z0-9._~-]*) echo "mcpserve: MCPSERVE_TOKEN / MCPSERVE_ADMIN_TOKEN may only use letters, digits, '.', '_', '~' and '-'" >&2; exit 1 ;;
        esac
    done
    if [ "${#token}" -lt 32 ]; then
        echo "mcpserve: MCPSERVE_TOKEN must be at least 32 random characters (or empty to generate one)" >&2
        exit 1
    fi
    if [ -n "$admin_token" ] && [ "${#admin_token}" -lt 32 ]; then
        echo "mcpserve: MCPSERVE_ADMIN_TOKEN must be at least 32 random characters (or empty for a random one per run)" >&2
        exit 1
    fi
    if [ -n "$admin_token" ] && [ "$admin_token" = "$token" ]; then
        echo "mcpserve: MCPSERVE_ADMIN_TOKEN must differ from MCPSERVE_TOKEN" >&2
        exit 1
    fi
    {
        echo "# mcpserve config. See https://github.com/totszwai/mcpserve"
        echo "[server]"
        echo "bind = \"0.0.0.0:39017\""
        echo "token = \"$token\""
        if [ -n "$admin_token" ]; then
            echo "admin_token = \"$admin_token\""
        fi
    } > "$config"
    echo "mcpserve: wrote $config" >&2
fi
exec mcpserve --config "$config" "$@"
