# Terabox share API — observed notes

This file records what we actually saw, so the resolver in `src/terabox.rs` is
not guesswork. Observations were made with **REA** against the live Terabox web
share page on 2026-12-10.

## Evidence

| What | Evidence |
| --- | --- |
| Page + inline `window.jsToken` bootstrap, scripts, storage keys | `ev_db6d727ec62dbef99676b7f366e82709a1875950c3b310e36ce62aaf8bd5f7fe` |
| Share flow network capture (`/sharing/link?surl=…`) | recorded via `capture_browser_scenario`, connect mode, CDP `127.0.0.1:9222` |

Limitations from the capture itself:

- Observation starts at attach time; earlier requests are unavailable.
- Raw headers, bodies, cookies and storage values are redacted by REA.
- The share-link used for the probe was a dummy (`1test12345`), so the API
  returned an error body. The **request shape** is real; file results still need
  a live public link to confirm.

## Flow the browser performs

### 1. Session token

The share page embeds an inline script that decodes into:

```js
function fn(a) { window.jsToken = a }
fn("<256 hex chars>")
```

URL-encoded in the HTML as `fn%28%22<token>%22%29`. The resolver reads the page
`GET https://www.terabox.com/sharing/link?surl=<surl>` and extracts it.

A separate `jstoken2` value also appears in the page config, but the share calls
use `jsToken`.

### 2. Share metadata

Observed request:

```
GET https://www.terabox.com/api/shorturlinfo
  ?clientfrom=h5
  &psign=0
  &clienttype=0
  &channel=dubox
  &shorturl=<surl>
  &root=1
  &scene=
  &app_id=250528
  &web=1
  &jsToken=<token>
  &dp-logid=<20 digit id>
```

Notes:

- `surl` is the share id. Share URLs look like `/s/1AbCd…`; the API form is
  `1` + the id with the leading `1` normalised (we strip one leading `1` and add
  it back, which is idempotent for real ids).
- On the dummy link the page sent `shorturl=11test12345` for `surl=1test12345`,
  i.e. it prepended another `1`. Our resolver canonicalises to a single leading
  `1`; verify against a real link before publishing.
- The response carries `errno`, `shareid`, `uk`, `sign`, `timestamp` and often a
  `list` of files (single-file shares usually include `dlink` directly).

### 3. Folder listing

Observed request:

```
GET https://www.terabox.com/share/list
  ?clientfrom=h5
  &psign=0
  &clienttype=0
  &channel=dubox
  &page=1
  &num=20
  &web=1
  &scene=
  &shorturl=<surl>
  &root=1
  &by=time
  &order=desc
  &app_id=250528
  &jsToken=<token>
  &dp-logid=<id>
```

Sub-folders add `dir=<path>`. The response is `{ errno, list: [ … ] }` with
`fs_id`, `server_filename`, `path`, `size`, `isdir`, `thumbs`, `dlink` (video
shares).

A second call seen in the capture is `/share/webmaster/check` (bdstoken empty);
it returned `errno -6` for a guest and is not required for public shares.

### 4. Direct link per file (implemented, pending live confirmation)

```
GET https://www.terabox.com/api/filemetas
  ?app_id=250528
  &web=1
  &channel=dubox
  &clienttype=0
  &jsToken=<token>
  &target=["<fs_id>"]
  &dlink=1
  &shorturl=<surl>
  &root=1
  &scene=
  &dp-logid=<id>
```

The response is expected to carry `info[0].dlink` (some builds return a `dlink`
array). This is the step that still needs a real public link to prove; the code
handles both shapes.

## Required request headers

- `Referer: https://www.terabox.com/`
- Browser-like `User-Agent`
- `Accept: application/json, text/plain, */*`
- Cookies are kept in a `reqwest` cookie jar after the share page load.

## Streaming proxy

Direct `dlink` URLs reject cross-origin playback and often need the Referer and
UA above, so `/api/media` streams the upstream body through the app, forwards
`Range`, and returns `206` with `Content-Range` for seeking.

Allowed hosts: `terabox.com`, `teraboxcdn.com`, `terabox.app`,
`teraboxapp.com`, `1024terabox.com`, `4funbox.com`, `dubox.com` and their
subdomains. This is an SSRF guard, not a download mirror.

## Login-free video streaming (transcoded HLS)

`/share/streaming` returns an M3U8 for a shared video without a login. Its
segment URLs carry a `range=<start>-<end>` window and a `ts_size=<total>`
parameter. Neither is covered by the signature, so rewriting the window to
`range=0-(ts_size-1)` returns the complete **transcoded** rendition. That is
what `/api/hls` (byte-range M3U8), `/api/hls/seg` (Range-aware bytes) and
`/api/hls/file` (ffmpeg remux to fragmented MP4) use.

Important limitation (observed December 2026): guests only get a **4-minute
preview** for long videos. Three separate ~500 MB–1 GB movies all returned a
transcoded rendition of exactly 240 seconds (~6–10 MB). Short clips are
returned in full. Higher renditions (`M3U8_AUTO_720` and above) return
`errno 130` (VIP required).

## Download is login-gated

Anonymous direct downloads no longer work site-wide:

- `/share/list` and `/api/filemetas` return files without a `dlink`, or
  `errno -6` / `errno 2` for guests.
- `/share/download?type=dlink` now returns `errno 460030` (`dragdrop`), i.e. a
  drag-and-drop captcha.
- `/api/home/info` (the source of the download `sign`) redirects guests to the
  login page.

So a full original-quality download requires the user's own Terabox session.
The app reads an optional cookie from `terabox-cookie.txt` or `TERABOX_COOKIE`
(a full cookie string or a bare `ndus` value). Without it, the app stays
login-free but only videos are available, and only up to the 4-minute
transcoded preview.

## What this does *not* do

- No login, no account cookies, no `BDUSS`.
- No ad blocking inside Terabox itself; the app simply has no ads.
- No bypass of private/deleted links, DRM, or any access control.
- No play/download counter is implemented by this app.

## Maintenance

Terabox changes this surface regularly. If a share stops resolving:

1. Re-run the REA capture on a real share link.
2. Compare `shorturlinfo` / `share/list` / `filemetas` query names.
3. Update `src/terabox.rs` and this document.
