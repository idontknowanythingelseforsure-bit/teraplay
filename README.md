# TeraPlay

An ad-free, no-login web player and downloader for **public Terabox share
links**. Paste a link, stream it in the browser, or save it — no account, no
play counter, no ad breaks.

> Independent tool. It hosts no files and is not affiliated with TeraBox.
> Only use it for content you have the rights to download.

## Features

- Paste a share link → browse files and folders → play or download.
- HTML5 player with Range/seek support, PiP and theater mode.
- Streaming proxy that fixes Referer/UA/CORS and supports `206 Partial Content`.
- Folder traversal with breadcrumbs.
- Local history and bookmarks (browser `localStorage` only; nothing uploaded).
- No ads, no analytics, no login, no app-imposed play/download counter.
- Single Rust binary serving the API and the static frontend.

## Quick start (Windows)

```powershell
cargo build --release
.\target\release\teraplay.exe
# open http://127.0.0.1:8787
```

Or during development:

```powershell
cargo run --release
```

### Configuration

| Variable | Default | Meaning |
| --- | --- | --- |
| `TERAPLAY_ADDR` | `127.0.0.1:8787` | Bind address. Use `0.0.0.0:8787` to expose it. |
| `TERAPLAY_WEB` | `web` | Folder containing `index.html`, `styles.css`, `app.js`. |
| `RUST_LOG` | `teraplay=info` | Log filter. |

Run from the project root (or set `TERAPLAY_WEB` to the absolute `web` path).

## How it works

```
browser ──POST /api/resolve──▶ Rust ──▶ terabox.com/api/shorturlinfo
        ◀──files/thumb URLs──        └──▶ terabox.com/share/list
        ──GET /api/media?u=…──▶ Rust ──▶ direct dlink (stream + Range)
```

- `GET /api/health` — liveness.
- `POST /api/resolve` `{ "url": "https://www.terabox.com/s/..." }` — share +
  file list.
- `GET /api/list?surl=&dir=&page=&num=` — folder page.
- `GET /api/file?surl=&fs_id=&name=` — direct links for one file.
- `GET /api/media?u=<dlink>&name=&dl=0|1` — proxied stream / download.

The live request shapes and the REA evidence behind them are in
[`docs/terabox-api.md`](docs/terabox-api.md).

## Project layout

```
Cargo.toml
src/
  main.rs      # axum routes, static serving
  terabox.rs   # share parsing, jsToken, shorturlinfo, share/list, filemetas
  proxy.rs     # streaming proxy with Range + host allowlist
web/
  index.html
  styles.css
  app.js
docs/
  terabox-api.md
```

## Deployment notes

It runs locally with no configuration. Before exposing it publicly:

1. Put it behind a TLS reverse proxy (Caddy/Nginx) and a rate limiter.
2. Add request logging/abuse controls; a public resolver can be used to hotlink
   large files.
3. Add DMCA/contact pages and honour takedown requests.
4. Review TeraBox's terms. Resolving and re-streaming third-party links may
   violate them, and hosted scraping carries legal risk.

### Content policy

This project intentionally does **not** ship adult content without an age gate.
If you add adult links, you are responsible for a real age-verification gate,
moderation, and the law where you operate. Do not use this code to distribute
sexual content involving minors, non-consensual content, or material you do not
have rights to.

## Limitations

- Terabox changes its API regularly; a share may stop resolving until the token
  or query names are updated (see `docs/terabox-api.md`).
- Private, deleted or login-only shares are not supported.
- The `filemetas` step is implemented from the observed flow but still needs a
  real public link to confirm end-to-end.
- No HLS transcoding: the player uses whatever direct file the share exposes.

## License

MIT.
