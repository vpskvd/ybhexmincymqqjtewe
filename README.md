# Neverlose Launcher 1.3.10

Windows x64 launcher: Tauri 2, Rust, Svelte 5 and TypeScript. GPL-3.0-only.
The vendored backend retains its upstream LICENSE.

## Integrated CS:GO path

The server, module parser, Lua libraries and injector are compiled into the
launcher. No server or injector EXE is downloaded, extracted or spawned.
CS:GO uses the pinned neverlose.dll asset from the public GitHub release v1.
Its URL, size and SHA256 were verified against the release metadata and the
inspected wrapper. A verified cache hit needs no GitHub API or checksum request;
missing/corrupt files use the direct asset URL. Background metadata checks remain
separate. A failed download preserves the previous file.

The server binds HTTP 127.0.0.1:30031 and WSS 127.0.0.1:30030 before DLL loading.
It generates a local TLS certificate in the resolved cloud directory. Configs,
scripts, styles, languages, avatar and type 7 menu state use the upstream storage.

The x64 launcher finds a running x86 CS:GO process or starts the selected Legacy
installation. LoadLibraryW is resolved from the target PE32 exports, including
forwarders. Architecture, memory operations, thread result and module mapping
are checked. Temporary steam.inf and steam_appid.txt changes have restoration
data; cleanup preserves concurrent user edits. ClientVersion comes from the
supplied injector and must be revalidated for a different game build.

When starting CS:GO, the launcher creates its primary thread suspended and reserves
the fixed dump range before that thread runs. Game allocations therefore use other
addresses. Before DLL entry, only this owned reserve is committed PRIVATE/RWX;
the inspected wrapper already supports accepting that exact precommitted range.
The original DLL is loaded unchanged, with ASLR and relocations intact. Previous
compat copies are no longer used. No foreign allocation is freed or repurposed.
Once DLL code may execute, the range remains with the game until process exit.
Another wrapper SHA256 requires profile revalidation. Windows settings are unchanged.
An already running game can be attached only if this range is still free;
otherwise exit it and let the launcher start a fresh process.

Mapping alone is not launch success: CS:GO must complete the local server session
registration after receiving auth/module/key messages. Failed initialization does
not update Last launch.

Closing the window after CS:GO loading hides it while the server keeps running.
Game exit stops the server and exits a hidden launcher. Unexpected server failure
restores the window and reports an error. Cleanup uses owned handles and never
kills processes by name. CS2 retains its separate existing path.

The former mixed CS:GO update entry is ignored. Optional status for Neverlose
uses games.csgo_neverlose; DLL selection always uses the dedicated v1 asset.
Unknown old JSON fields cannot select another product.

## Build and checks

Use Windows x64, MSVC Build Tools with Windows SDK, Rust x86_64-pc-windows-msvc
and Bun. Dependencies are pinned by bun.lock and Cargo.lock.

```powershell
bun install --frozen-lockfile
bun run check
bun test
cargo test --locked --manifest-path src-tauri/Cargo.toml --lib
$env:CARGO_BUILD_JOBS = '1'
bun run tauri build --no-bundle
```

Output: src-tauri/target/release/Neverlose.exe.

```powershell
cargo test --locked --manifest-path src-tauri/vendor/femboylose/server/rust-server/Cargo.toml --target-dir src-tauri/target --lib
cmd /c tests\native\build.cmd
$env:NL_TEST_X86_HOST = (Resolve-Path tests\native\out\probe-host.exe).Path
$env:NL_TEST_X86_DLL = (Resolve-Path tests\native\out\probe.dll).Path
$env:NL_TEST_X86_ADOPT_DLL = (Resolve-Path tests\native\out\adopt.dll).Path
cargo test --locked --manifest-path src-tauri/Cargo.toml --lib injector::tests -- --ignored
```

The fixtures check normal DLL loading, second-load rejection, occupied-range
rejection, suspended startup, reservation cancellation and allocation adoption.
They do not start a game. Select the ignored tests explicitly with the variables.
Server tests use temporary storage and ephemeral ports: HTTP, certificate-verified
WSS upgrade, shutdown/rebind and occupied-port cleanup.

## Runtime and data

Copy the EXE to Windows 10/11 x64 with Steam and the selected game installed.
WebView2 is required. Existing prerequisite code can obtain Microsoft WebView2
and x86 VC++ installers, verifying Microsoft Authenticode before execution.
These prerequisites are separate from GitHub components. The existing
administrator manifest is retained.

NL_CLOUD_PATH must be absolute and nonempty. Without an override, existing
C:\neverlose, C:\nl-cloud and C:\nl_cloud directories are checked in that order;
new installations use C:\neverlose. Launcher and server share the resolved path.

Profile and subscription preferences are local data. Subscription deadlines
persist separately from server state. Zero days means lifetime; profile edits
do not extend deadlines. CS2 projections retain locks, revisions, checksums and
backups. A server rewrite cannot reset the separate subscription metadata.
Launch timestamps are stored separately in launcher-launches.json, with atomic
updates and an interprocess lock. Existing state timestamps migrate once.

## Interface

CS:GO has one product and no Software selector. Background update checks remain,
with actual errors and Retry displayed. Checking-status text and the automatic
save caption are absent. The avatar's Change caption is fully hidden and clipped
until hover; opening the profile does not expose a partial strip. Tab and
Shift+Tab navigation are blocked, and button/link focus outlines are suppressed.
Metadata values use the theme accent color. Blue, Black and Light remain.
Native hex addresses containing 403/429 are not interpreted as HTTP status codes.

See docs/integration-plan.md for the plan. Earlier audits describe earlier source
states. Build and neutral-fixture success do not establish initialization of the
downloaded DLL inside a running game.
