# Tapeur implementation evidence

Checked 2026-12-12 against public assets only. No real browser cookies or authenticated feeds were accessed during implementation/tests.

## Current web contracts

The public `https://x.com/i/embed` shell still supplies the legacy responsive-web manifest, verification key, animation frames and `window.__INITIAL_STATE__.featureSwitch.defaultConfig`. `/home` can instead supply the newer x-web/Relay application. Tapeur deliberately does not mix Relay IDs with legacy variables/responses.

Observed assets (examples, not baked-in IDs/hashes):

- `https://abs.twimg.com/responsive-web/client-web/main.5c6896a7263f0d9ba.js`: SearchTimeline, UserByScreenName, UserTweets, public bearer, GraphQL transport and feature switch implementation.
- `https://abs.twimg.com/responsive-web/client-web/shared~bundle.Compose~bundle.HomeTimeline~bundle.LoggedInMain.be8c49e084068a90a.js`: HomeTimeline and HomeLatestTimeline contracts/callers.
- `https://abs.twimg.com/responsive-web/client-web/shared~bundle.BookmarkFolders~bundle.Bookmarks~bundle.History.e08a0fb490fefbeaa.js`: Bookmarks contract/caller.

`src/discovery.rs` reconstructs asset paths from numeric name/hash maps (7/16-character hashes), then extracts legacy operation IDs and feature names. Calls are limited to the public embed and fixed `abs.twimg.com/responsive-web/client-web/` path; redirects are disabled and no credentials are attached to bootstrap requests.

### Missing feature flag resolved from primary source

The current config omits `responsive_web_made_on_x_label_enabled`. This is **not** guessed as a false default: the current web transport explicitly implements:

```js
function a(e) {
  if (e && e.length > 0) {
    let t = {};
    return e.forEach(e => {
      t[e] = !0 === r.getValueWithoutScribeImpression(e)
    }), t
  }
}
```

The feature getter in the same main bundle (module 732407) defaults missing values to null. Consequently the wire feature value is false for absent/non-true values. Tapeur mirrors that strict comparison and rejects an entirely missing config. This does not imply that public configuration matches every authenticated account's feature rollout; HAR import remains available to supply exact account-specific contracts.

### Requests

Primary-source callers supersede older third-party defaults:

- Home: count, includePromotedContent, requestContext, withCommunity from `c9s_enabled`.
- Following: count, includePromotedContent, requestContext, enableRanking=false for chronological mode.
- Home/Following use GET normally; only a nonempty seen-tweet list forces POST. Tapeur does not track impressions, so discovered requests use GET. Imported POST reads are supported and signed as POST, with queryId in the JSON body.
- Search: rawQuery, count, product=Latest, querySource=typed_query, withGrokTranslatedBio=false and withQuickPromoteEligibilityTweetFields=false.
- Bookmarks: count and includePromotedContent=true (promoted entries are excluded from rendering).
- UserByScreenName: screen_name and withGrokTranslatedBio from the matching config flag.
- UserTweets: userId, count, includePromotedContent=true, withQuickPromoteEligibilityTweetFields=true and withVoice from config.
- Optional field toggles follow these callers and are filtered against the operation's field metadata. Tapeur requests no payment fields; article plaintext is false as in the profile caller.

## Rust signing

Pinned MIT dependency: `xitter-txid = '=0.2.0'`.

- https://docs.rs/xitter-txid/0.2.0/xitter_txid/transaction/struct.ClientTransaction.html
- https://github.com/amaanq/xitter-txid
- https://github.com/vladkens/twscrape/blob/1a9ef721e246529b9cbec108463ef07d5d986211/twscrape/xclid.py

The crate accepts HTML/JS supplied by Tapeur, with no network client or browser runtime. IDs are regenerated from the request method/path and current time. Same method/path in the same second produces the same ID; real-server acceptance is not verified. The public smoke test constructs the signer; a synthetic offline test checks method/path binding. These are not authenticated acceptance tests.

Context7 had no matching xitter-txid docs, so the published crate source was inspected. Context7 was used for ureq, regex, egui and rusqlite APIs.

## Dedicated sign-in (v0.3.0)

`src/login.rs` runs the same binary with a guarded `--login-helper` flag in a separate process, avoiding GTK/egui event-loop mixing. Installed `webkitgtk-6.0`/GTK4 were checked before adding `webkit6 0.4` and `gtk4 0.9` Rust bindings. Context7 WebKitGTK/gtk4-rs docs and the downloaded bindings were inspected for ephemeral sessions, cookie-manager callbacks, policy decisions and GTK application APIs. No system packages were installed.

The login URL is `https://x.com/i/flow/login`. Navigation uses a parsed exact HTTPS origin check; unrelated navigation and all new-window actions are rejected. Downloads and permission requests are denied. TLS errors are not overridden. The page can load its own remote assets, but Tapeur does not execute injected login scripts or intercept form fields. Google/Apple pop-up flows and passkeys are unsupported; X username/password/2FA are handled on the actual X page.

A fresh ephemeral network session provides cookies. Cookie changes trigger a privileged lookup for `https://x.com/`; both unique session cookies must pass domain/path/secure/expiry validation, and `auth_token` must be HttpOnly. The helper sends only the cookie pair and its user agent through private stdout to its parent. A capped protocol parser rejects malformed/oversized payloads. A handshake and stdin/stdout pipe checks prevent accidental terminal invocation. Stderr is discarded and JavaScript console-to-stdout is disabled. The parent keeps a private stdin pipe open; EOF terminates the helper after parent exit/crash. Cancellation kills and reaps it; successful handoff/close exits the ephemeral process. No persistent browser profile is used.

After acquisition, public contract setup runs off the UI thread and Home is requested automatically. Only a successful native feed response sets the connected label. Setup failures retain the session for explicit retry; feed failures retain the client for Refresh. Cancel/close returns the UI to idle. Disconnect clears pending as well as active sessions. No session refresh or secure-memory-zeroization guarantee is implemented.

Zen discovery/import and the rusqlite dependency were removed. The masked Cookie/HAR fallback remains collapsed under Advanced.

### Observed versus unverified

- Actual live X login page rendered with an **Email or username** entry; [screenshot](login-v0.3.0.png) was captured before the final shell styling/status-copy polish. No credentials were entered.
- Offline tests exercise URL/cookie restrictions, malformed/oversized IPC, API parsing and signing, plus cancellation/error/success UI event transitions. The desktop smoke script checks plain helper invocation rejection, invalid handshake and parent-pipe EOF cleanup without credentials. A repeated EOF check exposed a native teardown crash when the reader thread called process exit; shutdown now runs on GTK's main thread and the final smoke check passed.
- Following the user's request to minimize connections, all further live X tests were stopped. Since resuming work, four unauthenticated helper windows had been launched (two EOF smoke checks, one diagnostic after the failure, one interrupted close-window check). No credentials or authenticated API tests were used. Further live verification needs explicit approval, one step at a time; do not automatically rerun live smoke/bootstrap checks.
- Password acceptance, 2FA completion, successful real-cookie handoff and authenticated native feed access remain **unverified**. X may block later steps or impose challenges even though the username screen renders.
- The screenshot showed an external-navigation warning from a non-user page resource. The final code still blocks that navigation but only displays that warning for user-triggered navigation; it does not relax the origin restriction.

## Remembered session (v0.4.1)

`src/session_store.rs` uses pinned `keyring 3.6.3` with synchronous Secret Service and OpenSSL crypto on the existing worker. Context7's versioned keyring-rs README and the fetched crate source were checked before implementation. Installed libdbus and a running GNOME Secret Service were verified through package/service metadata only; no actual credentials were accessed.

The stable keyring identity is service `com.sapiens.tapeur`, account `x-session`. Version-1 payloads contain only normalized `auth_token`/`ct0` and optional user agent. Loading revalidates the bounded schema and headers; no cookies, passwords, HAR requests, or bearer values are written to app-managed files. Unknown/malformed data is preserved until explicit replacement or sign-out. Missing-entry deletion is idempotent; access/deletion failures are sanitized and visible rather than reported as success.

Normal startup loads the saved session once, runs public setup once and requests Home once. It never opens login automatically or loops on a rejected/expired session. The sample mode skips restoration and all real keyring access. New logins/imports are saved before public setup, so a transient API setup failure does not require another login. Sign out clears the pending/active worker sessions and asks the keyring to delete the saved entry; a failed deletion remains visibly warned because the next launch could restore it.

Offline tests use private mock entries, not a global backend switch or the user's keyring. Coverage includes codec roundtrip/minimal payloads, injection/malformed/version/size rejection, missing/idempotent delete and mocked read/write/delete failure preservation, plus UI save-warning/restore/sign-out transitions. No live login, API, bootstrap, CDN or real-keyring persistence test was run for this version. X can expire/revoke the stored session; refresh/rotation remains outside this change.

## Feed navigation and media interaction (v0.5.0)

The centered native column keeps the existing palette and 10px avatar corners. Main versus visited profile routes are separate; only Search exposes a profile-lookup field. The sidebar Profile route lazily resolves the account once per client session, never from a timeline author's identity.

The fixed identity read is `GET https://api.x.com/1.1/account/settings.json`, without query/body. Source evidence: pinned Twikit [endpoint/settings](https://github.com/d60/twikit/blob/c3b7220866f8582009fe2d1155b6fe92192a2711/twikit/client/v11.py#L109), [domain](https://github.com/d60/twikit/blob/c3b7220866f8582009fe2d1155b6fe92192a2711/twikit/constants.py#L4), and [user_id resolution](https://github.com/d60/twikit/blob/c3b7220866f8582009fe2d1155b6fe92192a2711/twikit/client/client.py#L663). Only that exact authenticated GET permits the additional `api.x.com` origin; redirects remain blocked and errors redacted. Returned handles are validated before use and cached only after success.

Post opening uses dynamically discovered `TweetDetail` with `focalTweetId` and an optional cursor. Verified reference contract: [Twikit tweet_detail](https://github.com/d60/twikit/blob/c3b7220866f8582009fe2d1155b6fe92192a2711/twikit/client/gql.py#L262). Conversation response ordering and module handling reference [Twikit parsing](https://github.com/d60/twikit/blob/c3b7220866f8582009fe2d1155b6fe92192a2711/twikit/client/client.py#L1552) and [twscrape fixture](https://github.com/vladkens/twscrape/blob/main/tests/mocked-data/raw_tweet_details.json); asset-name references come from [TwitterInternalAPIDocument](https://github.com/fa0311/TwitterInternalAPIDocument/blob/master/docs/json/ScriptLoadJson.json). The strict conversation parser orders the focal post first, excludes unrelated/recommended/promoted entries and keeps one top-level cursor. Per-branch ShowMore, unavailable replies and account-specific rollout differences remain limits.

The post's background uses a parent click scope; child profile/media/link controls take priority. Back retains at most eight page snapshots and restores their scroll offsets without fetching again. Reply-to and repost attribution are parsed, and quoted posts are bounded to one level. Decorative labels must not consume parent clicks; body text keeps drag selection.

The image modal interpolates source-to-fitted rectangles with a 0.2-second reversible transition, dims the backdrop and keeps click/focus inside the modal until outside/Escape/Close dismissal finishes. It reuses the existing cached image texture. Profile header avatars request `_400x400` only for recognized thumbnail suffixes on validated image-CDN paths; feed avatars retain their small variants.

Playback observes libmpv `time-pos`, `duration` and `eof-reached` properties with typed events. Seek and volume writes are asynchronous on the render worker, bounded/coalesced, and operate on the already downloaded local clip. Context7 mpv/egui docs and installed headers/registry source were checked; egui 0.38 was not indexed, so exact signatures were checked locally. Controls remain over the media, preserving click-to-play videos and viewport-limited GIF autoplay.

Verification for this release is headless and local only: synthetic identity/thread/post fixtures, isolated mock keyring tests, `egui::Context` input simulations and local-file libmpv playback. No visible desktop windows, input automation, user-desktop screenshots, real-keyring access or live X/login/API/bootstrap/CDN calls were made. Source/documentation retrieval is not a live integration test: current account identity, threads and high-resolution CDN variants remain unverified.

## Navigation, shared reply rows and original media (v0.6.0)

Mouse Extra1/Extra2 and Alt+Left/Right use bounded cached Back/Forward stacks, preserving page contents and scroll offsets without refetching. Back dismisses an open media modal before changing pages. New navigation discards Forward entries; account replacement/sign-out clears both stacks. The sidebar is 250px and the centered timeline is up to 940px. A full-width ScrollArea surrounds the whole content page rather than just the narrow feed, and wheel input over the sidebar is forwarded to it.

Replies are flat rows below their parent in one outer card, not quote-style nesting. Parent IDs come from `in_reply_to_status_id_str`; included ancestors supply immediate context without extra requests. Missing parents remain links to their post IDs. Flattened parents are shared through `Arc<Post>` so a long post is not copied once per reply. Regression coverage includes 2,000 replies sharing a 1 MiB parent. The post text removes exact attachment-entity links only for rendered media, preserving ordinary links, Unicode, punctuation and newlines. Open-on-X and copy-link post actions were removed.

The evidenced modern banner field is `banner.image_url`, alongside legacy `profile_banner_url`: [pinned parser fixture](https://github.com/4cuck/teapawt/blob/cc6a2698e24c56b708c47db270a238d6d20023f2/src/api/parser/user.rs). Validated base banner URLs remain intact; known size variants can request 1500x500 in the viewer. Header avatars open as media, while timeline avatars still navigate to profiles.

Explicitly opening photos requests the original CDN variant separately from its 1024px timeline texture. URL forms follow [gallery-dl's Twitter extractor](https://github.com/mikf/gallery-dl/blob/master/gallery_dl/extractor/twitter.py): validated photo URLs use `name=orig`, avatar thumbnail suffixes are removed for originals, and recognized banner size suffixes are upgraded. The viewer keeps the thumbnail until the sharper texture arrives. Original decode/output and texture-cache budgets are separate and bounded; obsolete original jobs are cancelled on gallery selection changes, close or sign-out. Blocking I/O still finishes only on return/timeout before observing cancellation.

The animated viewer uses proportional padding, no visible Close button, click-picture/outside/Escape dismissal, focus restoration and previous/next arrows for mixed attachments. It stops outgoing clips when switching. Video controls are a compact 52px bottom strip (68px for narrow media), without a Video tag. GIFs retain a small bottom-corner tag and no Pause button; click/Space provides the pause alternative.

All 43 active tests passed headlessly with synthetic input, mock credentials, localhost HTTP fixtures and generated local media; the live bootstrap test stayed ignored. Tests cover full-page scrolling and mouse history, shared flat reply geometry, banner/link/parent parsing, independent media clicks, original-quality decoding and cache reuse, abandoned-gallery cancellation, modal/gallery keyboard input and actual local playback controls. No desktop windows, real input automation, screenshots, login/API/bootstrap/CDN requests or real-keyring access were used. Physical input, live banner/original availability and account-specific responses remain unverified.

## Profile tabs, linked text and motion (v0.7.0)

Profile routes now select Posts, Answer, Repost or Media. `UserTweetsAndReplies` and `UserMedia` remain dynamically discovered legacy operations; no query IDs are hardcoded. Variable/operation evidence comes from [Twikit's pinned GraphQL implementation](https://github.com/d60/twikit/blob/c3b7220866f8582009fe2d1155b6fe92192a2711/twikit/client/gql.py), with `bundle.UserProfile` included from the existing TwitterInternalAPIDocument route reference. Posts/Repost independently request `UserTweets` and filter by ownership/repost credit; Answer retains authored replies, Media retains authored media posts. Current-account profile metadata and the signed-in handle are cached, avoiding repeated lookup on tab switches. Modern website parsing follows the same pinned teapawt user parser as the banner, with legacy expanded URL fallback and HTTP(S) validation.

Bottom pagination is visibility-gated and serialized by the existing worker/busy state. It waits at least 900ms between automatic requests, never retries errors, and stops on empty/duplicate pages, repeated cursors or retention trimming. Filtered-empty pages retain advancing cursors for an explicit Load more action. Sample mode never requests pages remotely. Append-only pagination does not stop current playback.

Inline text is laid out as a single wrapping galley with per-link hit regions, preserving whitespace and newlines. Validated HTTP(S) URLs, common bare domains and ASCII X mentions are pink and keyboard-accessible. URL actions are emitted to the parent, which suppresses external opening in sample mode. Unsafe schemes, userinfo, paths masquerading as domains and emails are excluded; ambiguous code-like bare suffixes require an explicit scheme. Trailing punctuation trimming is linear. Unlike earlier selectable labels, inline prose is not drag-selectable. Body and link clicks route separately.

Sidebar/tab hover and selection, card outlines, page opacity, link underlines and media interactions use brief interruptible motion; no decorative infinite loops were added. The profile shows the whole banner with a fixed 10px-corner PFP overlapping its bottom edge. The gallery slides neighboring attachments horizontally; the video strip uses vector controls, activity-based fading and fullscreen without restarting the player. Context7 egui documentation and installed 0.38 sources were checked; Context7 did not have that exact version indexed.

All 61 active tests passed headlessly, including regressions for cache-pressure download loops and panoramic/tall gallery photos. The live bootstrap test stayed ignored. Formatting, Clippy with warnings denied, and the optimized build passed. No visible windows, real input automation, screenshots, X/login/API/bootstrap/CDN calls or real keyring access were used. Live tab contracts and window-manager fullscreen behavior remain unverified.
