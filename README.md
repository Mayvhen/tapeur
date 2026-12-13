<div align="center">

<img src="docs/feed-v0.4.0.png" width="760" alt="Tapeur showing an offline sample timeline">

<h1>tapeur</h1>

<p><strong>A native X timeline for Linux. Rust, egui and libmpv — no browser tabs, no API bill.</strong></p>

[![latest release](https://img.shields.io/github/v/release/Mayvhen/tapeur?color=d3869b&label=release)](https://github.com/Mayvhen/tapeur/releases/latest)
![tests](https://img.shields.io/badge/tests-100%20offline%20%C2%B7%201%20ignored-d3869b)
![rust](https://img.shields.io/badge/rust-stable-d3869b)
![platform](https://img.shields.io/badge/platform-linux-d3869b)

Home · Following · Search · Bookmarks · Profiles · Threads · Messages · Composer · Photos · Video · GIF

</div>

Tapeur draws X in a native window: warm dark surfaces, a 300px sidebar, rounded-square avatars and a full-width feed that keeps your place. Media is fetched and decoded locally, video plays through libmpv, and every X interaction is either a documented Web Intent or an explicit, opt-in API call you authorize yourself.

It started as a personal experiment: how much of X can be rebuilt as a real desktop app without shipping a browser? Every version below was built and published, in order, as it happened.

## Install

1. Open [Releases](https://github.com/Mayvhen/tapeur/releases) and grab the newest `linux-x86_64.bin` asset.
2. Make it executable and run it:

```sh
chmod +x tapeur-v0.9.4-linux-x86_64.bin
./tapeur-v0.9.4-linux-x86_64.bin --sample
```

`--sample` is the safe tour: fictional accounts, locally drawn images, a synthetic video and a looping GIF. No network, no cookies, no keyring, no X connection.

**Runtime libraries:** GTK4, WebKitGTK 6.0, libsoup 3, OpenSSL, libdbus, libmpv and a desktop Secret Service for remembered sign-in. This is not a static binary; see [Build](#build).

## What it does

| | |
|---|---|
| **Native timeline** | Full-width feed, pinned toolbar, centered **Fetch new tweets** that inserts posts above your reading position instead of jumping to the top. Cached Back/Forward with scroll restore. |
| **Reading** | Threads with shared parent and reply boxes, relative ages, colored emoji including 🏳️‍⚧️, pink links and @mentions, profiles with uncropped banners. |
| **Media** | Two-column photo grid with complete, uncropped previews. Animated gallery viewer that requests the original CDN variant. Click-to-play video with seek, volume, remembered audio and fullscreen. GIFs autoplay muted, up to two at once. |
| **Actions** | Reply, repost, quote and like. Free mode uses X Web Intents in a visible Tapeur window; the reader's account state refreshes once when you come back. |
| **Composer** | Native drafts, drag and drop, emoji and GIF pickers, up to four photos or one GIF/MP4. |
| **Accounts** | Reader mode, optional remembered sign-in in the desktop keyring, and optional official API v2 accounts with OAuth 2.0 PKCE. |

<div align="center">
<table>
<tr>
<td><img src="docs/profile-v0.4.0.png" width="380" alt="Profile with banner and rounded-square avatar"></td>
<td><img src="docs/gif-v0.4.0.png" width="380" alt="GIF autoplay in the timeline"></td>
</tr>
<tr>
<td align="center"><sub>Profiles: whole banner, overlapping PFP</sub></td>
<td align="center"><sub>Muted GIF playback with a discreet tag</sub></td>
</tr>
<tr>
<td><img src="docs/video-v0.4.0-a.png" width="380" alt="Video frame with controls"></td>
<td><img src="docs/login-v0.3.0.png" width="380" alt="Isolated X sign-in window"></td>
</tr>
<tr>
<td align="center"><sub>libmpv playback, software rendered</sub></td>
<td align="center"><sub>Sign-in happens on x.com, in its own window</sub></td>
</tr>
</table>
<sub>Offline sample fixtures from v0.4.0, not proof of live X compatibility.</sub>
</div>

## Signing in, without surprises

Tapeur never asks for your password and never receives your cookies.

- **Free mode (default).** Likes, reposts, replies and quotes open [X Web Intents](https://docs.x.com/x-for-websites/web-intents/overview) in a reusable Tapeur window. The site and its confirmation controls stay visible; there is no hidden clicking or script injection. After a like or repost, switching back triggers one reader check — icons reflect the reader account, which may differ from the website account. No polling.
- **Optional saved profile.** Enable **Remember X on this device** once and Tapeur reopens X Home in later launches, using WebKit data under `$XDG_DATA_HOME/tapeur/x-web`. **Account → Forget saved X sign-in…** deletes it. This sign-in is separate from the reader and from your normal browser.
- **Optional reader.** The separate legacy reader signs in through an ephemeral WebKit session and keeps only `auth_token`, `ct0` and the user agent in your desktop keyring.
- **Optional official API.** Disabled for every run until you turn it on. Bring your own X Native App Client ID; requests may be billed to your developer project by X.

Nothing in this repository contains a token, cookie, key, client secret, handle or saved session. Checked before publishing; the only sample identity is fictional.

## Honest limits

- X's private web API is undocumented and can change without notice. Public discovery and offline tests do not prove authenticated access.
- Free actions need you to confirm on X. Tapeur cannot verify a web write, so it may show a stale icon until the next reader check.
- Quote posting requires Enterprise access on the official API; encrypted X Chat is unsupported; Google/Apple sign-in and passkeys are not implemented.
- 1920 × 1080 decode ceiling, 640 × 360 software-rendered playback per clip, 64 MiB per clip download, no HLS or DRM.
- No notifications, no background polling, and GUI behaviour is verified only by headless tests.

## Version history

Every release asset is the real build from that moment, published in order.

| Version | Date | Milestone |
|---|---|---|
| [v0.1.0](https://github.com/Mayvhen/tapeur/releases/tag/v0.1.0) | 2026-12-12 | Earliest preserved build |
| [v0.2.0](https://github.com/Mayvhen/tapeur/releases/tag/v0.2.0) | 2026-12-12 | Reader iteration |
| [v0.3.0](https://github.com/Mayvhen/tapeur/releases/tag/v0.3.0) | 2026-12-12 | Dedicated X sign-in window |
| [v0.4.0](https://github.com/Mayvhen/tapeur/releases/tag/v0.4.0) | 2026-12-13 | Photos, video and GIF playback |
| [v0.4.1](https://github.com/Mayvhen/tapeur/releases/tag/v0.4.1) | 2026-12-13 | Session remembered in the keyring |
| [v0.5.0](https://github.com/Mayvhen/tapeur/releases/tag/v0.5.0) | 2026-12-13 | Feed navigation and media interaction |
| [v0.6.0](https://github.com/Mayvhen/tapeur/releases/tag/v0.6.0) | 2026-12-13 | Shared reply rows, original quality media |
| [v0.7.0](https://github.com/Mayvhen/tapeur/releases/tag/v0.7.0) | 2026-12-13 | Profile tabs, linked text, motion |
| [v0.8.0](https://github.com/Mayvhen/tapeur/releases/tag/v0.8.0) | 2026-12-13 | Relative ages, pinned controls, color emoji |
| [v0.9.0](https://github.com/Mayvhen/tapeur/releases/tag/v0.9.0) | 2026-12-13 | Native composer, account switching, anchored updates |
| [v0.9.1](https://github.com/Mayvhen/tapeur/releases/tag/v0.9.1) | 2026-12-13 | Free browser actions, explicit API opt-in |
| [v0.9.2](https://github.com/Mayvhen/tapeur/releases/tag/v0.9.2) | 2026-12-13 | Isolated X-only web process |
| [v0.9.3](https://github.com/Mayvhen/tapeur/releases/tag/v0.9.3) | 2026-12-14 | Reusable X window, optional saved profile |
| [v0.9.4](https://github.com/Mayvhen/tapeur/releases/tag/v0.9.4) | 2026-12-14 | Complete photo previews, reader reaction refresh |

Source history starts at v0.9.4: earlier builds were kept as binaries and are published here in their original order. Build paths inside the uploaded binaries were rewritten from the developer's home directory; behaviour is unchanged.

## Build

```sh
cargo run --release -j4
```

Built on CachyOS against installed GTK4, WebKitGTK 6.0, libsoup 3, OpenSSL, libdbus and libmpv (software render API). Remembered sign-in needs an unlocked Secret Service such as GNOME Keyring or KWallet.

```sh
cargo test --offline --locked -j3
cargo clippy --offline --locked --all-targets -j3 -- -D warnings
```

The live checks contact X and are ignored by default; run them only if you mean to.

## Privacy

- Session cookies never enter this repository and are stored only in the desktop keyring or the optional WebKit profile.
- Navigation is restricted to parsed HTTPS `x.com` URLs; new windows, downloads, permission requests and TLS bypasses are blocked.
- Media uses a separate anonymous client: no cookies, no authorization headers, only `pbs.twimg.com` and `video.twimg.com`.
- Errors omit response bodies; IPC uses a private pipe, never arguments, the clipboard or logs.

<details>
<summary><strong>Full technical notes</strong> — sign-in mechanics, media bounds, verification log</summary>

### X in Tapeur (v0.9.4) — no API credits

To stay signed in across launches, select **Home → Remember X on this device** before opening X. Click **Open X in Tapeur** and sign in directly on x.com. Tapeur automatically reopens X Home with this profile on later launches. This sign-in is separate from both the reader and your regular browser. **Post → Continue on X** takes your text to one reusable Tapeur X window without browser tabs or an address bar. Check the active account, attach media there, and confirm on X. **Restart action** reopens the original link if sign-in redirects you away. It can discard edits on X. Tapeur keeps the native draft until you close it and cannot verify publication.

Paste a public post link on **Home**, or use the reader's reply, like and repost controls. These use X Web Intents; undo opens the original and quote includes a link. **Messages** opens X's inbox. The website and its confirmation controls remain visible. No background clicking, script injection or transfer of sign-in data from the reader.

After a like or repost opens X, switching back to Tapeur triggers one post check through the connected reader. The icons reflect the reader account, which may differ from the website account. Missing viewer flags leave existing icons unchanged. There is no polling or paid API fallback.

Temporary mode lasts until Tapeur quits. The optional saved profile lets WebKit store site data in `$XDG_DATA_HOME/tapeur/x-web` (normally `~/.local/share/tapeur/x-web`), outside the keyring. X can still expire the sign-in. **Account → Forget saved X sign-in…** closes the X window and deletes that local profile after confirmation. Save web edits before changing actions or modes. If X blocks embedded sign-in, select **Account → Use my external browser instead for this run**. Draft text is included in the link, so it may appear in browser history. Optional paid OAuth authorization remains external; sample mode never opens X.

### Optional interactive API accounts

Open **Account**, explicitly enable potentially billable X API features for this run, then choose **Restore authorized accounts** or enter the public OAuth 2.0 Client ID of an X **Native App** with read, write and direct message permissions. Register `http://127.0.0.1:47832/callback` exactly. Select **Authorize in browser** and confirm the intended account on X. No client secret is needed. X may bill your developer project for requests, including suggestions and automatic pagination.

- The sidebar footer shows who is active. Click it to switch or manage accounts. Authorizations are stored separately from the old reader in the desktop keyring. Switching clears the current feed, history, suggestions and in-memory message drafts. Sign-out removes local authorization, not the grant on X.
- **Post** opens the composer. Drag files onto the timeline or composer, or use the chooser (Zenity) or path entry. Attach up to four photos, one GIF, or one MP4. The GIF picker searches four bundled animations and accepts custom files. Upload starts only on submission. Check your profile before resending after an uncertain result.
- The speech bubble replies, arrows offer repost/undo or quote, and the heart toggles like. Viewer reaction state may be incomplete until a confirmed action. [X restricts quote posting to Enterprise](https://docs.x.com/x-api/posts/create-post). Other actions depend on API access and account permissions.
- **Messages** reads the latest 100 legacy DM events within 30 days and sends text. Refresh manually. Encrypted X Chat is not included.
- Authorized Home and Following both use reverse chronology. Threads use recent direct replies. Search suggestions match names and handles from up to 2,000 followed accounts first, then X user search. After two characters, a 450 ms pause can send the query to X. Select an account to open it, or press Enter to search posts.
- `--sample` uses fictional accounts and local simulations, never publishes, and represents submitted attachments by count. The legacy reader below is separate and cannot post, send messages or request account suggestions.

### Legacy reader (read only)

1. Open **Account → Legacy reader** and click **Sign in to X**.
2. Enter your X username/email, password and any verification code on X's page.
3. When both session cookies are available, the sign-in window closes. Tapeur remembers the session in your desktop keyring, then attempts to load Home. Next time, choose **Account → Restore saved sign-in** to reopen the reader.

The footer identifies **Reader mode**. If Home fails, use **Fetch new tweets**; the session remains in memory. If public API setup fails first, **Account → Retry connection with acquired session** retries without another login.

Use **Cancel sign-in** or close the login window to cancel. Closing Tapeur also terminates an unfinished sign-in. Sign-in has a 15-minute limit. **Account → Sign out and forget saved sign-in** clears both the keyring entry and the in-memory session/feed; it does not revoke that session on X's servers.

- **Restore saved sign-in** makes one reader connection attempt, not a retry loop. An expired or revoked session may still need a fresh sign-in.
- Only `auth_token`, `ct0` and the matching user agent are stored under `com.sapiens.tapeur` / `x-session`. Passwords, HAR contracts and request history are not stored. There is no plain-text file fallback.
- A locked/unavailable keyring shows a warning. You can use the current session for this run, unlock the keyring and **Retry remembering sign-in**, or retry restoring it. Keyring calls run on the worker, not the UI thread.
- Sign-out deletion errors are shown explicitly: the app forgets its in-memory session, but the saved entry may remain until you unlock the keyring and retry Sign out. Temporary API/network errors never erase the saved session.
- One remembered account is supported; a new sign-in replaces the saved account after a successful keyring write. Older releases cannot save a session retroactively. `--sample` never accesses the real keyring or starts a restore.

Google/Apple pop-up sign-in and passkeys are not implemented; use X's username/password flow. X may still impose challenges or reject embedded-browser login. A rendered username page is not proof that password/2FA or authenticated API access will succeed.

### Privacy and boundaries

- Each legacy reader sign-in runs in a separate invocation of Tapeur, with an ephemeral WebKit network session and no persistent browser profile. Only the validated session cookie pair and user agent are remembered separately in the desktop keyring.
- Tapeur does not inspect password fields or inject login scripts. Password/2FA entry belongs to X's page. WebKit processes the page as a browser engine; this is not a custom password form.
- Only `auth_token` and `ct0` are transferred, using the privileged cookie manager. Both must be present and unique, secure, unexpired and scoped to `x.com`/`.x.com`, path `/`; `auth_token` must also be HttpOnly.
- Session handoff is a bounded private parent/child pipe, never a command-line argument, clipboard, terminal or log. The helper requires piped stdin/stdout and a protocol handshake; plain `--login-helper` invocation is rejected.
- Navigation is restricted to parsed HTTPS URLs with exact host `x.com`, no userinfo, and the standard HTTPS port. New windows, downloads and permission requests are blocked; TLS errors are not bypassed. X's normal third-party page resources still load.
- Parent-pipe EOF closes the helper even if the parent crashes. Cancel kills/reaps the helper; ordinary close/success exits the process and discards the ephemeral context.
- The native API client sends session headers only to X, blocks redirects and bounds responses. Errors omit response bodies. Remembered credentials use the desktop keyring, never an app-managed plain-text cookie file. Memory is not guaranteed to be securely zeroized or excluded from OS swap/crash facilities; other processes with access to an unlocked desktop session remain a risk.

The masked Cookie/HAR fallback remains under **Account → Advanced** for troubleshooting. It is not the primary sign-in flow; treat exported session data like a password. Tapeur's direct rusqlite dependency and browser-profile import were removed in v0.3.0; system WebKit still has its own transitive dependencies.

### Implemented and limits

Home, Following, Search, Messages, Bookmarks, Profile and Post/replies views. The timeline uses the remaining desktop width beside a **300px sidebar**. The fixed toolbar keeps the page title, history controls and **Back to top** at the left and search at the right. **Fetch new tweets** in the center inserts new posts above the current reading position without jumping to the top. At the 500-post limit, return to the top before fetching. Wheel input over the toolbar or sidebar still scrolls the feed; profiles and banners scroll with the page. Near the bottom, the focused feed automatically requests one next page at a time, spaced at least 900ms apart. Errors/rate limits, empty or duplicate pages, repeated cursors and the 500-post retention boundary stop automatic loading; **Load more** remains available when a fresh cursor exists. No background feed polling or automatic retries.

- **Profile** opens the active account, not the last visited author. The legacy reader resolves identity on the first Profile visit. Authorized accounts use their verified user ID.
- **Posts / Answer / Repost / Media** each request their own page. Authorized accounts filter the user timeline; the legacy reader uses `UserTweets`, `UserTweetsAndReplies` and `UserMedia`. Empty filtered pages keep their next cursor for manual continuation.
- Display names, posts and bios use the local Noto Color Emoji font for emoji, including 🏳️‍⚧️. Install that font if it is missing; otherwise unsupported symbols may fall back to monochrome or missing glyphs. Tweet text, bios, locations and websites render safe HTTP(S) links and @mentions in pink, with keyboard activation. Mentions open profiles; external URLs open the default browser only outside sample mode. The profile header's own @handle stays plain. Inline text is not drag-selectable.
- Clicking a feed avatar/name opens that user's profile. In the top-right search field, press **Enter** to search posts, or type `@handle` and choose **Profile** to open that account. Authorized accounts show following-first user suggestions as you type. If a lookup fails, choose **Retry suggestions** to resume. Profiles show the entire banner without cropping, with the rounded-square PFP overlapping its lower edge; both modern `banner.image_url` and legacy banners are supported. The large profile PFP itself opens as media; feed PFPs still navigate. Large profile PFPs upgrade recognized thumbnail suffixes to `_400x400`, and the viewer requests the original. All avatars retain **10px rounded-square** corners.
- Clicking a post's text or background opens its full post and available replies. The speech bubble opens the reply composer. Avatars, media and video controls keep their own actions. **Mouse Back/Forward**, **Alt+Left/Right** and visible navigation buttons restore cached page data and scroll position without refetching. Back closes an open media preview first. History holds eight pages per direction, discards Forward pages on new navigation, and clears on sign-out/account replacement.
- **Parent posts and replies share one box, with replies listed directly below—not nested quote cards.** Included parents are shared in memory; unavailable parent content is a link to the original post, never invented text. Reposts have a filled card like other posts. Quoted originals use a darker inset card. Each dated post shows its age beside the date (e.g. **Dec 13 2026 · 8 minutes ago**). Visible ages update locally, without a feed refresh or X request. Repost credit and reply-to links are included; attachment URLs are removed from the post text only when the corresponding media is rendered. Ordinary links are preserved.
- Replies use X's server-selected ordering and one top-level cursor. Protected/deleted/hidden replies and per-branch “Show more” are not guaranteed; this does not claim every comment is accessible.

Photos appear in an aspect-aware two-column grid (up to four attachments), centered and never cropped. Opening a photo animates it into a **padded, dimmed-background viewer** and requests the original CDN variant separately from the timeline thumbnail. The thumbnail stays visible until the sharper version arrives. **Click the picture again, outside it, press Escape, or mouse Back to shrink it back**; there is no Close button. **Gallery arrows and Left/Right keys** animate a horizontal carousel through the post's attachments, with spaced neighboring items visible, including mixed photo/video/GIF galleries. Navigation stops at the first and last attachment; nothing repeats. Playback stops when switching or closing. Profile banners/PFPs use the same viewer. Focus remains inside and returns to the opener on close.

**Videos remain click-to-play**, with a small play triangle on a translucent rounded square. The translucent **bottom control strip** fades away during idle playback and reappears on activity, focus, pause or errors. It includes Play/Pause/Replay, vector Mute/Unmute, a short **0–100% volume slider**, **seek bar**, observed **elapsed/total time**, and **Fullscreen**. Fullscreen reuses the current playback instead of downloading/restarting it and restores the prior window state on close. There is no Video tag. Seeking waits for a reported duration, works while paused/after EOF, and uses asynchronous commands. Click anywhere on the video to start it. One user-started video at a time, muted by default. Subsequent videos reuse the last mute and volume settings. Normal exit saves changes to `$XDG_CONFIG_HOME/tapeur/audio.json` (usually `~/.config/tapeur/audio.json`); `--sample` uses only in-memory preferences. GIFs stay muted. Sidebar/tab selection, hover/press feedback, page transitions, links, controls and gallery movement use short animations without shifting the feed layout.

**Visible GIFs autoplay muted and loop**, with a discreet small GIF tag near the bottom corner, **no visible Pause button**. Clicking/focusing a GIF and pressing Space pauses/resumes it. Up to **two visible GIFs** can run alongside the video; further GIFs display the limit and start when a slot is free. Offscreen playback/navigation stop the decoder. Minimized/occluded windows stop playback when reported; a one-second visibility heartbeat suspends decode if UI frames stop. GIF playback does not require posting permissions. Notifications are not implemented.

#### Media bounds and limits

- Media has a separate anonymous HTTP client; it never receives cookies, authorization or API/session headers. Only HTTPS exact `pbs.twimg.com` for images and `video.twimg.com` for clips, standard port, no userinfo/fragments, no redirects. No retries or polling; failed images retry only on the user's button. Only visible images are queued.
- Two image workers; at most two pending loads, 8 MiB per image download. Timeline images: 4096 × 4096 source cap, 64 MiB decode allocation limit, downsampled to 1024 × 1024; texture cache 32 MiB / 64 entries. Explicitly opened originals: 8192 × 8192 source cap, 128 MiB decode limit, downsampled to 3072 × 3072; separate texture cache 96 MiB / 8 entries. Current viewer/in-flight textures add to these cache budgets. If visible thumbnails exceed the cache budget, evicted images require manual Retry instead of repeatedly downloading. Gallery photos use the loaded texture's actual proportions, including very wide or tall images. Completed originals are reused; gallery switches/close cancel obsolete original work. Failed original loads keep the thumbnail and offer manual Retry. Decode limits are best-effort where codecs cannot enforce them. All caches clear on sign-out.
- Three fixed playback/download workers: one video and two GIF slots. Each clip download is capped at 64 MiB, with a 30-second overall timeout (12 seconds for images). Cancellation is checked between body reads: a stalled network read/setup can finish only when it returns or times out. Clips download fully before playback; Stop/navigation cancels rather than retrying. Failed GIFs do not automatically retry on repaint or viewport return; Retry is explicit.
- Downloaded clips reuse a bounded session cache: at most 8 private unlinked files / 128 MiB, plus at most 3 active file references and in-flight downloads. Scrolling away and back reuses the file while cached; there is no persistent disk cache. Disconnect clears the cache. Temporary files disappear when their final handle closes.
- Playback uses installed libmpv on workers, with configuration/scripts/external references disabled, local-file-only demuxing, 2 decoder threads per clip, an 8 MiB demux buffer and a 1920 × 1080 decoded-pixel ceiling. **At most 640 × 360 software-rendered output per clip at up to ~30 fps**, preserving the declared aspect ratio, uploaded into egui textures. Core playback commands are asynchronous on the render worker. This deliberately favors bounded CPU/copies over a larger GPU-render integration. It is not a process sandbox or hard whole-process memory ceiling; native codec internals also allocate memory.
- Prefer an MP4 variant up to 2.2 Mbps; otherwise the smallest supplied MP4. HLS-only/DRM streams, clips over the size/decode cap, separate fullscreen video windows, captions and adaptive streaming are not implemented. Unsupported media says so; it is not silently replaced by an external player. Image descriptions remain available to accessibility tools without visible captions.
- Background network/decode work, no feed polling, at most 500 posts per loaded page and eight cached history pages per direction retained. The current feed is not virtualized; image downloads are visibility-gated.

X's private web API is undocumented and may change or reject requests. Public discovery and offline tests do not prove authenticated access. Account-specific feature rollouts may differ from public defaults; new Relay operations are unsupported. Cookies are not refreshed after the login helper closes. Unofficial access may violate X's terms or affect your account.

### Verification log

**v0.9.4:** 100 offline tests passed, one live test ignored. Full photo previews, centered aspect-aware rows and reader reaction refresh. No desktop, X, keyring or live-request testing.

**v0.9.3:** 98 headless tests passed, one live test ignored. Startup routing, sample isolation and local profile creation, locking and removal were checked offline. Window reuse and real sign-in persistence across restarts remain unverified.

**v0.9.2:** 96 offline tests passed, one live test ignored. Checks cover X-only URLs, the private window channel, draft retention, explicit browser fallback and sample isolation. Formatting, Clippy and release build passed. No desktop, X, login, or keyring testing.

**v0.9.1:** 95 offline tests passed, including browser link validation, draft retention, and API opt-in checks. Formatting, Clippy with warnings denied, and the optimized build passed. The live bootstrap test stayed ignored. Browser launch and X confirmation were not tested.

**v0.9.0:** 92 offline tests passed, including following-first search, account isolation, anchored timeline updates, reaction icons, composer drops, upload fixtures and simulated messages. The live bootstrap test stayed ignored. Formatting, Clippy with warnings denied, and the optimized build passed. No real keyring, browser authorization, desktop interaction or live X requests were tested.

**v0.8.0:** 71 headless tests passed, including relative post ages and time zones, pinned controls and Back to top, full-width repost cards, search history, color emoji, finite galleries, video surface clicks and audio preferences. The live bootstrap test stayed ignored.

**v0.7.0 verification was headless and offline:** profile-tab routes/filtering/cached identity, separate synthetic tab content, safe inline-link parsing and keyboard/pointer activation, centered navigation geometry, serialized bottom pagination and error/no-progress stops, plus media layout/playback regressions. No live X or desktop interaction checks; account-specific tab responses and physical fullscreen behavior remain unverified.

**v0.6.0 checks were headless and offline:** synthetic mouse Back/Forward, full-width wheel input over gutters/header/sidebar, flat parent/reply box geometry, modern/legacy banner fixtures, attachment-link cleanup and shared-parent allocation tests; separate original-quality decoding/cache and mixed gallery navigation, padded click-to-dismiss viewing, profile-PFP clicks, compact playback controls and discreet GIF overlays. Real X responses, CDN original availability, saved-keyring restart and physical desktop interactions remain unverified.

**v0.5.0 checks were headless and offline:** no desktop windows, focus/input automation, screenshots of the user's desktop, real keyring access or live X/login/API/bootstrap/CDN requests. Tests exercise centered geometry, own-versus-other-profile navigation, cached Back/scroll state, independent post/child-control click routing, reply/quote/repost parsing, thread cursors/unavailable roots, avatar URL boundaries, animated preview pointer/keyboard/focus behavior, and actual local-file libmpv duration/seek/pause/EOF/resume. Live identity/thread contracts and high-resolution CDN availability remain unverified.

**v0.4.1 remembered-session verification is local-only:** fake sessions and an isolated mock keyring cover roundtrip restore, idempotent removal, malformed stored data, unsupported versions, header validation and locked/unavailable store failures. UI event tests cover restore failures, save warnings surviving feed success, and sign-out deletion errors. The real keyring's service availability was checked without reading or writing credentials; real-session restart behavior remains unverified.

**v0.4.0 media development and verification were local-only:** no live login, authenticated API, public bootstrap or X CDN requests; no real cookies. Tests cover synthetic core/legacy profiles, photos/MP4/GIF variants, strict media URL boundaries, a localhost-only HTTP fixture proving no auth headers/redirects and download limits, actual changing libmpv frames, GIF looping, pause and rapid stop/replay, portrait output, viewport autoplay limits, hidden/offscreen stop, and cached scroll-back without retrying failures.

Historical v0.3.0 evidence only: X's live login page was visually checked: the **Email or username** entry rendered. No real username, password, 2FA code or authenticated session was entered; final authentication and native feed acceptance remain unverified.

Live smoke check, **only if you mean it** (it contacts X):

```sh
python src/login_smoke.py target/release/tapeur --allow-live-x
```

Do not repeatedly open sign-in windows or run the public discovery test against X. There are no automatic login/API retry loops.

See [implementation evidence](docs/research.md) for web contracts and signing limits.

</details>

## License

No license has been chosen yet, so default copyright applies. Ask before reusing.

<sub>Not affiliated with X Corp. X and Twitter are trademarks of their respective owners.</sub>