# Neverwin profile file protocol

The layouts below were checked against the installed payload's file
reader/writer and existing files. On 2026-12-13 the x64 payload at
`C:\neverwin\payload.dll` had SHA256
`868bcd15cd6c61a54e152ea322914c24ae86badf5c845903087ccb5cf1180a2d`.
Live profile validation is at RVA `0x1336BF8`, subscription validation at
RVA `0x133630C`; the name/avatar writer at RVA `0x1335588` advances their
separate revisions at packet offsets 24 and 32. These observations apply to
this build; different file versions must retain the documented version/layout.
They describe local profile preferences,
not account authentication. No remote-thread or process-injection changes are
needed to publish updates through the existing file watcher.

## Persistent profile: NPF1

Used by `C:\neverwin\profile.bin` and
`%LOCALAPPDATA%\Neverwin\profile-settings-v1.bin`.

| File offset | Size | Meaning |
|---|---:|---|
| 0 | 4 | ASCII NPF1 |
| 4 | 4 | Payload length: 288 + image byte count |
| 8 | 8 | ASCII NLUPD01 followed by NUL |
| 16 | 4 | Version 1 |
| 20 | 4 | Update flags: 1 = name, 2 = avatar; write 3 for both |
| 24 | 8 | Actual image byte count (upper 32 bits zero) |
| 32 | 8 | Image content/cache identifier |
| 40 | 256 | NUL-terminated UTF-8 name |
| 296 | variable | Encoded image, 1-32768 bytes |
| after image | 4 | ASCII NPX1 |
| +4 | 4 | Explicit subscription override flag |
| +8 | 8 | Unix expiration timestamp; zero = lifetime |

The old launcher confused update flags with subscription type, used a fixed
image length and never changed the image cache identifier. The encoder now
always sets both update flags, measures the image, and derives its identifier
from SHA256. JPEG conversion is native, bounded and independent of PowerShell.

## Live profile: NWPSYNC1

Used by `%LOCALAPPDATA%\Neverwin\profile-sync-v1.bin`.

| Offset | Size | Meaning |
|---|---:|---|
| 0 | 8 | ASCII NWPSYNC1 |
| 8 | 4 | Version 1 |
| 12 | 4 | Total length: 304 + image byte count |
| 16 | 8 | Overall revision, nonzero |
| 24 | 8 | Name revision, nonzero and no greater than overall revision |
| 32 | 8 | Avatar revision, nonzero and no greater than overall revision |
| 40 | 4 | Actual image length, 1-32768 |
| 44 | 4 | CRC32 of the complete file, treating these four bytes as zero |
| 48 | 256 | NUL-terminated UTF-8 name |
| 304 | variable | Encoded image |

All three revision values advance together for a complete profile update.
The revision is greater than the previous on-disk value. The writer holds
`profile-sync-v1.lock` with read/write access and no sharing, matching the
watcher's lock protocol. Files are replaced atomically in their own directories.

## Subscription: NWSUBSY1

Used by `%LOCALAPPDATA%\Neverwin\subscription-sync-v1.bin`.

| Offset | Size | Meaning |
|---|---:|---|
| 0 | 8 | ASCII NWSUBSY1 |
| 8 | 4 | Version 1 |
| 12 | 4 | CRC32 of all 32 bytes, treating these four bytes as zero |
| 16 | 8 | Nonzero revision |
| 24 | 8 | Absolute Unix expiration timestamp; zero = lifetime |

The former constant CRC and days/saved-at layout are recognized only for
one-time migration. New writes use the actual protocol, so the consumer can
validate the packet and calculate remaining time with the launcher closed.

## Canonical deadline

`launcher-subscription.json` in the cloud directory stores version 1 and
`expires_at`, which is null for lifetime or an absolute Unix timestamp. The
shared `state.json` contains a projection for compatibility. A helper rewriting
that shared file does not reset the canonical deadline. Remaining days use
ceiling division of positive remaining seconds by 86400. A passed deadline is
expired, not lifetime. Profile-only saves do not change this deadline.

The original files are backed up once before replacement. Unit/integration tests
exercise the codecs and isolated directory writes. Actual visual acceptance in
an injected game session is a separate runtime check.

## Bidirectional bridge

Opening or refreshing the launcher imports newer game field revisions before
reading the UI settings. Reads do not publish an older launcher snapshot. The
UI refreshes every two seconds while visible, and on focus/visibility changes;
it preserves active input drafts, in-flight saves and the chosen config.

`launcher-profile-sync.json` stores version 1, the last imported/exported name,
avatar and subscription revisions, and the canonical username. The canonical
username repairs stale CS:GO server rewrites of `state.json`. The avatar and
absolute deadline remain in `avatar.png` and `launcher-subscription.json`.
Although the avatar filename is historical, its content can be PNG/JPEG and its
data URL uses the actual image signature.

Every explicit save or CS2 launch holds the same game lock across import,
field-specific edits and export. A subscription/avatar save sends no username
override. New game resets are imported like other valid snapshots. Deadlines
are imported as absolute timestamps, including zero/lifetime and passed/expired
values; reading does not renew them. Compatible images keep their original bytes
instead of accumulating JPEG conversion losses. Export advances beyond both
the previous profile and subscription revisions, then acknowledges the writes.

Readers bound packet sizes and validate magic, version, lengths, CRC, UTF-8,
image decoding and revision relationships. Invalid inputs block export and
preserve the original files. Tests use isolated synthetic game packets for
reopen, reset, interleaved field saves, stale server state and malformed input.

Manual runtime check: edit name/avatar/subscription in the installed CS2 DLL,
return to the launcher, and verify the values refresh; close/reopen the launcher
and verify they persist. Then change just one launcher field and check the
other game fields remain. This game/UI interaction is not automated.
