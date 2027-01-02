# mcpserve

One MCP endpoint for all your MCP servers. mcpserve reads a `config.toml`, starts each MCP server listed there (local stdio programs or remote Streamable HTTP servers), and serves all of their tools and prompts on a single Streamable HTTP endpoint:

```
http://127.0.0.1:39017/mcp
```

Tools and prompts are renamed `<name>__<tool>` (for example `music__generate_song`) and routed back to the server they came from. Agents discover them the standard way: `initialize`, then `tools/list` / `prompts/list`. When a server is turned on or off, connected clients get `notifications/tools/list_changed`. Log messages (`notifications/message`) a server sends on its own, such as "job finished", are forwarded to session-based clients with the logger name prefixed by the server's name.

## Example: a home setup

Run mcpserve wherever the tools should live, and give your agents one endpoint per machine. A common split is a personal PC for anything that should use its CPU/GPU, plus an always-on home server / NAS (running mcpserve as a Docker app) for shared, stateful plugins:

```mermaid
flowchart LR
    agent["Your agent / MCP client<br/>(anywhere)"]

    subgraph home["Your home"]
        subgraph pc["Personal PC — desktop app (tray + bubble)<br/>local plugins share the PC's CPU/GPU"]
            pcserve["mcpserve<br/>127.0.0.1:39017/mcp"]
            pctailscale["mcp-tailscale-mon"]
            pcserve -->|stdio| pctailscale
        end

        subgraph nas["Home server / NAS — Docker app, always on"]
            nasserve["mcpserve<br/>0.0.0.0:39017/mcp + token"]
            bridge["mcp-agent-bridge<br/>(task queue)"]
            device["mcp-device-bridge<br/>(optional, paired devices)"]
            nastailscale["mcp-tailscale-mon"]
            nasserve -->|stdio| bridge
            nasserve -->|stdio| device
            nasserve -->|stdio| nastailscale
        end

        paired["Paired device"]
    end

    tailscale["Tailscale<br/>(private network)"]

    agent -->|"private HTTPS via Tailscale Serve"| nasserve
    agent -->|"private, via Tailscale"| pcserve
    paired -->|"polls directly with its scoped<br/>device token (not via mcpserve)"| device
    pctailscale -.->|"status / start / serve"| tailscale
    nastailscale -.->|"status / start / serve"| tailscale
```

Both installs use the same `config.toml` format; each plugin is just another `[[mcp]]` entry, so adding one never changes how agents connect. Keep stateful plugins such as `mcp-agent-bridge` and `mcp-device-bridge` on one machine only, so there is a single task queue and a single device registry. A paired device polls `mcp-device-bridge` directly rather than through mcpserve, because mcpserve's stdio children are trusted as admin and cannot see the device's scoped token. Reach both endpoints over a private network such as Tailscale — do not port-forward mcpserve to the internet (see [Security](#security)).

## Run

```bash
cargo install --git https://github.com/totszwai/mcpserve
mcpserve                      # uses <config dir>/mcpserve/config.toml
mcpserve --config ./config.toml
mcpserve --ui                 # also serve the Settings and Logs pages on the same port
```

The default config is `%APPDATA%\mcpserve\config.toml` on Windows, `~/.config/mcpserve/config.toml` on Linux and `~/Library/Application Support/mcpserve/config.toml` on macOS. A commented template is written there on first run. Logs go to stderr (`RUST_LOG=debug` for more), including each child's stderr, the log messages it sends and any `log_files` you list.

## Config

```toml
[server]
bind = "127.0.0.1:39017"      # default
# token = "..."        # at least 32 random characters; required if bind is not a loopback address
# admin_token = "..."  # at least 32 random characters, different from token; Settings/Logs pages only
# allowed_hosts = ["my-pc.lan"]  # extra Host names accepted (loopback and *.ts.net always are)

# Songs with YuE2: https://github.com/totszwai/mcp-music-synth
[[mcp]]
name = "music"
command = "uvx"
args = ["--refresh-package", "mcp-music-synth", "--from", "git+https://github.com/totszwai/mcp-music-synth", "mcp-music-synth"]
env = { YUE2_URL = "http://127.0.0.1:8087", OUTPUT_DIR = "C:/Users/you/Music/songs" }
log_files = ["C:/Users/you/AppData/Roaming/music-synth/workspace/yue2.log"]
enabled = true

# Tailscale status and auto-start: https://github.com/totszwai/mcp-tailscale-mon
# (see its README for the install command)
[[mcp]]
name = "tailscale"
command = "mcp-tailscale-mon"
enabled = true

# A remote Streamable HTTP server
[[mcp]]
name = "remote"
url = "https://example.com/mcp"
headers = { Authorization = "Bearer ..." }
enabled = false
```

| Key | Meaning |
| --- | --- |
| `name` | Prefix for its tools. Letters, digits, `-`, `_`; no `__`. Keep it short: a prefixed name over 64 characters is skipped with a warning. |
| `command`, `args`, `env`, `cwd` | A stdio server. `command` is looked up on PATH (Windows `.cmd` shims like `npx` work). |
| `url`, `headers` | A remote Streamable HTTP server instead. |
| `log_files` | Files the server writes its own logs to (use full paths). New lines are added to mcpserve's log under the server's name, prefixed with the file name, so they show up in the Logs window. Only lines written after mcpserve starts following are shown; a file that doesn't exist yet is picked up when it appears. Changing this list restarts that server. |
| `enabled` | Defaults to `true`. Toggling a server at runtime writes this back, keeping your comments. |

`--refresh-package <package>` makes `uvx` check for a newer version of just that package on each launch, so a server installed from git picks up updates without clearing the uv cache. An existing `config.toml` is never rewritten, so add the flag to its `args` yourself.

A server that fails to start or crashes is shown as errored and logged; the rest keep working. On Windows, children run without console windows and are killed with mcpserve (job object). `[server]` changes need a restart; `[[mcp]]` changes apply on reload and only restart the entries that changed.

## Connect a client

Any client that speaks Streamable HTTP, for example:

```json
{ "mcpServers": { "mcpserve": { "url": "http://127.0.0.1:39017/mcp" } } }
```

With a token, send `Authorization: Bearer <token>`.

## Use as a library

The headless binary is a thin wrapper over the library, so a UI can run it in-process:

```rust
let hub = mcpserve::Hub::start(mcpserve::config::default_path()).await?;
hub.list().await;                    // name, enabled, status (running/stopped/error)
hub.set_enabled("music", false).await?;
hub.reload().await?;                 // re-read config.toml
let listener = tokio::net::TcpListener::bind(hub.config().await.bind_addr()?).await?;
mcpserve::serve(hub, listener, cancellation_token).await?;
```

## Headless web UI

`mcpserve --ui` (or `MCPSERVE_UI=1`) also serves the desktop app's Settings and Logs pages on the same port as `/mcp`:

```
http://127.0.0.1:39017/?t=<token>
```

The pages need `?t=<admin_token>` on every request. That is `[server] admin_token` when one is set; otherwise it is random for each run and printed in the log as `settings: http://...`. It is deliberately never the MCP `token`: holding the credential agents use must not grant config editing, and the page token does not grant access to `/mcp` (which still needs its `Authorization: Bearer <token>` header). Anyone with the page token can edit `config.toml`, so treat the URL like a password. With `--ui`, logs also go to `mcpserve.log` next to `config.toml`.

## Docker

The `Dockerfile` builds the headless `mcpserve` binary on Debian with `uv`/`uvx`, Python and git, so Python MCP servers installed with `uvx` (including from git) run out of the box. It runs as a non-root user (uid 10001) and keeps `config.toml`, `mcpserve.log` and the uv cache in `/data`. The web UI is on by default (`MCPSERVE_UI=1`).

```bash
docker compose up -d          # pulls ghcr.io/totszwai/mcpserve:latest; to build locally, uncomment `build: .` in docker-compose.yml and add --build
docker compose logs mcpserve     # shows the settings URL (random admin token) on each start
```

On the first start, if `/data/config.toml` does not exist, the entrypoint writes one with `bind = "0.0.0.0:39017"` and `token` set to `MCPSERVE_TOKEN`, or to a random token if that variable is empty; `MCPSERVE_ADMIN_TOKEN`, when set, becomes `[server] admin_token`. Both variables must be at least 32 characters and may only use letters, digits, `.`, `_`, `~` and `-`. An existing `config.toml` is never changed. Point MCP clients at `http://<host>:39017/mcp` with `Authorization: Bearer <token>`, and open the settings URL from the log (or `http://<host>:39017/?t=<admin_token>`).

The mounted `/data` directory must be writable by uid 10001. Inside a container, `bind` must not be a loopback address, or published ports and other containers cannot reach it; a non-loopback bind requires a token. The compose file publishes the port on `127.0.0.1` only by default, so reach it through a private reverse proxy such as Tailscale Serve on the host, or deliberately widen the published port to your LAN/tailnet. Never port-forward it to the internet.

## Desktop app (tray + bubble)

`ui/` is a Tauri v2 app that runs the same gateway in-process and adds:

- **Tray icon** with Settings, Logs, Show/Hide bubble and Quit.
- **Logs window** (tray > Logs): a live tail of mcpserve's own log and every server's stderr, log messages and `log_files`, with a filter per server. It keeps the last 2000 lines; `mcpserve.log` next to `config.toml` has the full run.
- **Bubble**: a small semi-transparent, always-on-top circle you can drag anywhere. Hover it to list your MCPs with their status (running, stopped, error) and a switch each. The window only grows while expanded, so it doesn't block clicks on the desktop. Its position is saved next to `config.toml` (`bubble.json`) and kept on a connected monitor.
- **Settings** opens `config.toml` in your browser: a plain editor that checks the file before saving and then applies it. The page is served on `127.0.0.1` only, behind a random token that changes every launch. It also links to the same live logs page.

```bash
cargo run -p mcpserve-ui --release      # or add: -- --config path/to/config.toml
```

Linux builds need the WebKitGTK dev packages (`libwebkit2gtk-4.1-dev libsoup-3.0-dev libayatana-appindicator3-dev librsvg2-dev`). Windows needs WebView2, which ships with Windows 10/11.

### Install on Windows

Download `setup.exe` from [Releases](https://github.com/totszwai/mcpserve/releases), run it (no admin needed), then start mcpserve from the Start Menu. It reads the same `%APPDATA%\mcpserve\config.toml` as the command-line build. The installer is unsigned, so SmartScreen shows "More info" > "Run anyway". Quit any other running copy first: only one can hold the port.

## Security

- **Anyone who can reach the endpoint can run every tool**, and editing `config.toml` means running any program as you. Treat both like a shell.
- It binds to `127.0.0.1` by default, and loopback requests whose `Host` header is not `localhost`, `127.0.0.1`, `::1`, a `*.ts.net` name (e.g. `my-pc.example.ts.net`, as sent by Tailscale Serve) or listed in `[server] allowed_hosts` are rejected with 403 (blocks DNS rebinding from web pages). On non-loopback binds an unexpected `Host` is logged as a warning (add yours to `allowed_hosts`); a browser `Origin` is only accepted when it is mcpserve's own origin (port included) on an allowed host, so opening Settings by LAN IP needs that IP in `allowed_hosts`.
- To expose it (LAN, Tailscale), set `bind` to that address and a random `token` of at least 32 characters; mcpserve refuses to start a non-loopback bind without one, rejects short or example-placeholder tokens, and logs an `EXPOSED` warning on every such start. Failed token attempts are logged and slowed down. Traffic is plain HTTP, so prefer a private network like Tailscale over the open internet, and never port-forward it.
- The Settings/Logs pages use a separate `admin_token` (random per run when unset), never the MCP `token`, so an agent credential cannot edit `config.toml`.
- Keep the config file private: it holds the tokens and any secrets in `env`/`headers`.

## Limits

- Resources are not passed through yet (tools and prompts are).
- Pagination is flattened: `tools/list` returns everything in one page.

## Development

```bash
cargo test      # includes an end-to-end test with examples/echo.rs as a stdio child
cargo clippy --all-targets -- -D warnings
```

## Releases

Releases are automated with [release-please](https://github.com/googleapis/release-please). Use conventional PR titles (`feat:`, `fix:`, `chore:`, ...), since PRs are squash-merged and the title becomes the commit title. After each merge to `main`, release-please opens or updates a release PR that bumps the version in both `Cargo.toml` files and `Cargo.lock` and updates `CHANGELOG.md` (`fix:` bumps the patch version, `feat:` the minor). Merging that release PR creates the `vX.Y.Z` tag and GitHub release, builds the Windows installer and attaches it to the release. The version comes from `ui/Cargo.toml`, so the installer name matches the tag. Pushing a `v*` tag by hand still builds and attaches the installer.
