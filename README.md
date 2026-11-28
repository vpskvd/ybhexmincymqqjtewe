# Neverlose Launcher 1.3.10

Windows desktop launcher built with Tauri 2, Rust, Svelte 5 and TypeScript.
Package metadata uses GPL-3.0-only to match the existing GPLv3 LICENSE file.

## Build and checks

```powershell
bun install --frozen-lockfile
bun run check
bun test
cargo test --locked --manifest-path src-tauri/Cargo.toml --lib
bun run tauri build --no-bundle
```

The output is `src-tauri/target/release/Neverlose.exe`. Distribution copies are
`dist/Neverlose.exe` and `dist/NeverloseLauncher.exe`, with SHA256SUMS.txt.
The release workflow checks/tests the project and copies the correct executable.
Manual workflow runs upload artifacts; tag runs also publish a release.
Version metadata is 1.3.10 throughout. EXEs remain unsigned unless the distributor
supplies a code-signing certificate and signing workflow.

## Startup updates

The launcher opens after its entrance animation and checks metadata in the
background once per process. Opening game cards does not poll GitHub. The
public launcher-channel.json in vpskvd/lksdhfkjswds
is read without credentials. Release snapshots are stored separately as offline
fallbacks; they cannot replace a live response or mark old releases as fresh.
Each process revalidates the GitHub release lists concurrently using conditional
GETs with a five-second request timeout for metadata. Asset
sizes and SHA256 remain verified before installation. Existing OUTDATED states
from the read-only channel are enforced on the card and in the native launch path.

Persistent responses use conditional GETs, per-session deduplication and shared
rate-limit backoff. Failed refreshes preserve cached data and report the failure
under Subscriptions. Launch errors use a centered transient Cannot load notice.
The launcher contains no administration UI, publishing commands or token handling.

## Single-EXE operation on another PC

Copy only `NeverloseLauncher.exe` to a Windows 10/11 x64 PC. Bun, Node, Rust,
Visual Studio, the source folder and developer migration folders are not needed
at runtime. Steam and the selected game must already be installed. Internet is
required to obtain release metadata and downloaded components. Runtime data and
cached downloads are created automatically outside the EXE.

If WebView2 is missing, startup downloads its Microsoft bootstrapper. If a
CS:GO helper needs a missing x86/x64 Visual C++ runtime, the matching Microsoft
redistributable is downloaded. An installer is executed only after Windows
verifies a valid Microsoft Corporation Authenticode signature. Installer/network
failures are reported; locked-down Windows installations may require their
administrator to allow runtime installation. These installers were not executed
during local maintenance tests because the runtimes are already present.

The helper server was checked in an empty working directory with an isolated
cloud directory. It generated its own localhost certificate/key and initial
cloud files. The tested server matches the SHA256 of the published v1 asset.
No external TLS directory is required. `NL_CERTS_PATH` is only an optional
compatibility override. Private TLS keys are not embedded in the launcher.
The old source pair remains in ignored `.local/certs` for recovery and must not
be distributed as secret material.

The administrator manifest is retained for system-drive data paths and native
process operations. CSP restricts the webview to packaged scripts/assets, inline
styles, local image data and Tauri IPC. Game process injection code is unchanged.

## Local data and subscription

CS:GO startup now writes the helper's required `created_at` string. The previous
launcher created `state.json` without it; the published v1 server exited with
code 101 and `missing field created_at` before opening either local port.
Existing files missing this field are migrated atomically, preserving all other
fields and the first original as `state.json.before-created-at`.

The launcher waits for ports 30030 and 30031 before starting the injector,
checks helper exits, and writes `server.log` and `injector.log` in the v1 binary
directory. Both x64 (server) and x86 (injector/DLL) Visual C++ runtimes are checked.
Successful helper startup is not a claim that in-game initialization completed.

The helper's default `<v1 binary directory>/nl_cloud` is connected to the resolved
shared cloud with a Windows junction, so manual starts also use the same files.
An empty secondary cloud is backed up before linking. A separate cloud containing
saved entries/files is preserved and reported for import rather than overwritten.
The link is verified after creation; a failed creation restores the old directory.

`NL_CLOUD_PATH` optionally overrides the data directory. It must be an absolute,
non-empty path and is used for both launcher settings and the helper server.
Otherwise existing directories are checked in order: `C:\neverlose`,
`C:\nl-cloud`, `C:\nl_cloud`; new installations use `C:\neverlose`.

`state.json` stores the profile, cached subscription values, configuration
references and launch timestamps. `launcher-subscription.json` keeps the
absolute subscription deadline separately, so helper-server state rewrites
cannot reset it. Zero days entered by the user means lifetime. Finite
subscriptions count down even while the launcher is closed; expiration never
turns a finite subscription into lifetime. Changing a name/avatar does not
extend the deadline. Old days-only data is migrated once.

The launcher serializes its JSON updates and atomically replaces files.
Unknown fields and malformed files are preserved. The launcher lock does not
coordinate arbitrary external applications editing state.json; subscription
metadata is protected from that specific problem by the separate file.

The CS:GO v1 server and helper both receive the resolved `NL_CLOUD_PATH`.
An existing game installation may also have its own `nl_cloud` directory.
On the maintained Steam installation, that path points to `C:\neverlose` via a
junction. The original Steam data was kept separately. Config and script files
from different `state.json` copies must be imported together with their
metadata through the app if needed.

Profile names contain 1-32 characters. Uploaded avatars accept PNG, JPEG, GIF or
WebP up to 4 MiB, with image dimension/allocation limits during decoding.
Subscription days accept integers from 0 to 36500. These are local preferences,
not proof of a paid license.

## Gamesense Lua search paths

The Gamesense launch path sets an isolated child-process LUA_PATH with absolute
`<selected game>/lua/?.lua`, `<selected game>/lua/?/init.lua` and game-root
fallbacks, followed by Lua's built-in defaults. Developer LuaJIT/LuaRocks
LUA_CPATH and LUA_INIT overrides are removed from the game/helper environment.
No user or machine environment variables are modified, and Lua files are not
moved or rewritten. The helper retains its own working directory to find its DLL.

If CS:GO was already running, close it completely and let the updated launcher
start it again: a running process retains its existing Lua environment.
Tests verify isolation and preserve SteamAppId; a neutral module was also
loaded with the installed LuaJIT from an unrelated working directory. Actual
Gamesense scripts inside the running game were not executed during maintenance.

## CS2 profile synchronization

The launcher writes four projections: `C:\neverwin\profile.bin`, plus
`profile-settings-v1.bin`, `profile-sync-v1.bin` and `subscription-sync-v1.bin`
in `%LOCALAPPDATA%\Neverwin`. Writes use the watcher's exclusive lock, atomic
replacement, increasing revisions and computed CRC32 values. The first previous
version of each file is kept with a `.launcher-backup` suffix.

Both name and avatar update flags are always set. Subscription status no longer
disables the image flag. Image length is the actual encoded size; the cache ID
changes with image content. Image conversion is compiled into the launcher and
automatically adjusts size/quality to meet the game's 32 KiB limit. PowerShell
is no longer used for profile generation.

Sync runs at launcher startup, after saved preferences and before CS2 loading.
Errors are displayed instead of silently ignored. Protocol encoding, locking
and persistence are tested locally; the final display inside running CS2 still
requires a game-session check. See [protocol notes](docs/profile-format.md).

## Download verification

The launcher resolves payload DLLs using current metadata from GitHub Releases
or the public GitHub update channel. Download URLs and redirects must stay on
GitHub hosts. The launcher verifies the fixed cache path by size and SHA256
before reuse. Release verification uses the asset digest or SHA256SUMS.txt.
Missing, malformed or conflicting hashes cause an error. Corrupt downloads
cannot replace the existing file.

CS:GO v1 downloads `neverlose.dll` from GitHub release v1 and checks the cached
DLL against the release's size and SHA256 before reuse. CS2 and Gamesense use
their existing release sources.

CS2 uses the selected stable release tag rather than an unrelated latest
release or an unverified file from Downloads. Successful launcher operations
record a timestamp; external helper process creation does not prove that the
helper completed its work.

## Interface and validation

The main shell has no border or shadow in any theme. Panel, input and card
borders use subdued palette values. Form controls inherit the launcher font
stack (Museo Sans, Inter, system sans-serif), including Cyrillic fallback and
tabular numerals. CS2 and CS:GO icons share a 22% clipping radius at every size;
the CS:GO bitmap's transparent inset is compensated inside the common clip.
Only the Load button receives a soft hover glow. The launcher uses the upstream
entrance sequence, with a 430 ms window expansion, a delayed card entrance and
a 190 ms menu fade. The profile and game panels use their original scale and
slide motions. The game panel and its backdrop fade together, with closing
transitions starting from the current position if interrupted. Reduced-motion
preferences remain respected.

API documentation opens the separate CS2 and CS:GO pages on docs.neverlose.cc:
`/cs2/product/overview/overview` and `/csgo/overview/overview`.

Panels use opaque theme colors. Opening/closing, menu and launch transitions
have coordinated timings, rapid close/reopen is safe, and reduced-motion
preferences are respected. Failed launches cancel progress animation and retain
actionable native error messages. The November 22 maintenance build was
type-checked and tested; visual review is left to the operator because the local
browser preview could not connect.

Tests cover state concurrency/corruption, integrity, input validation, progress
cleanup, avatar packets, all profile files, subscription countdown/migration
and helper-state rewrites. Pre-change sources and original distribution files
are preserved in ignored `.backups/before-fixes`.

## Launcher appearance and avatar autosave

The profile dialog provides Blue, Black and Light choices under the subscription
field. The choice is saved in `launcher-appearance.json`; game style selection
and the original `.style` files are not modified. Blue is the default launcher
theme. Frontend and native code consume the same complete palette file, including
opaque surfaces, input colors, borders, text and button states.

Selecting a valid avatar saves it immediately without Save/Cancel buttons.
Avatar saves are independent of nickname/subscription drafts, and closing the
profile does not cancel an upload. The window waits for pending photo saves
before closing. Failed saves restore the last saved preview and show an error;
a CS2 sync error is distinguished from successful local photo persistence.
Name/subscription saves now make the same distinction, preventing retries of an
already committed subscription just because its game projection failed.

See [maintenance audit](docs/audit-2026-11-22.md) for the verified update failure,
changes, build commands and remaining runtime checks.
