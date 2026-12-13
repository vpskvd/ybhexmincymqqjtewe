//! File protocol used by Neverwin's profile watcher. No process injection here.
use crate::{error::LauncherError, state};
use image::{imageops::FilterType, ImageReader, Rgb, RgbImage};
use sha2::{Digest, Sha256};
use std::{io::Cursor, path::Path};

const MAX_AVATAR: usize = 32_768;

pub fn prepare_avatar(bytes: Option<&[u8]>) -> Result<Vec<u8>, LauncherError> {
    let source = if let Some(bytes) = bytes {
        let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(4096);
        limits.max_image_height = Some(4096);
        limits.max_alloc = Some(64 * 1024 * 1024);
        reader.limits(limits);
        reader.decode().map_err(|e| LauncherError::Validation(format!("invalid avatar: {e}")))?
    } else {
        image::DynamicImage::ImageRgb8(RgbImage::from_pixel(64, 64, Rgb([3, 13, 25])))
    };
    // Keep an already compatible game image byte-for-byte. Re-encoding on every
    // name/subscription save would degrade JPEGs and change their cache ID.
    if let Some(bytes) = bytes {
        if bytes.len() <= MAX_AVATAR && source.width() <= 256 && source.height() <= 256
            && (bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.starts_with(b"\xff\xd8\xff")) {
            return Ok(bytes.to_vec());
        }
    }
    for edge in [256, 192, 128, 96] {
        let rgba = source.resize(edge, edge, FilterType::Lanczos3).to_rgba8();
        let mut rgb = RgbImage::new(rgba.width(), rgba.height());
        for (x, y, pixel) in rgba.enumerate_pixels() {
            let alpha = u32::from(pixel[3]);
            let background = [3u32, 13, 25];
            rgb.put_pixel(x, y, Rgb(std::array::from_fn(|c| ((u32::from(pixel[c]) * alpha + background[c] * (255 - alpha)) / 255) as u8)));
        }
        for quality in [90, 80, 65, 50] {
            let mut encoded = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, quality)
                .encode_image(&rgb).map_err(|e| LauncherError::Validation(e.to_string()))?;
            if encoded.len() <= MAX_AVATAR { return Ok(encoded); }
        }
    }
    Err(LauncherError::Validation("avatar could not be encoded within the 32 KiB game limit".into()))
}

fn crc32_zeroed(bytes: &[u8], field: std::ops::Range<usize>) -> u32 {
    let mut crc = !0u32;
    for (index, byte) in bytes.iter().enumerate() {
        crc ^= if field.contains(&index) { 0 } else { u32::from(*byte) };
        for _ in 0..8 { crc = (crc >> 1) ^ (0xedb88320u32.wrapping_mul(crc & 1)); }
    }
    !crc
}

fn name_bytes(name: &str) -> Result<[u8; 256], LauncherError> {
    if name.trim().is_empty() || name.len() > 255 || name.chars().any(char::is_control) {
        return Err(LauncherError::Validation("invalid profile name".into()));
    }
    let mut result = [0u8; 256];
    result[..name.len()].copy_from_slice(name.as_bytes());
    Ok(result)
}

pub fn encode_profile(name: &str, avatar: &[u8], expiry: Option<u64>) -> Result<Vec<u8>, LauncherError> {
    if avatar.is_empty() || avatar.len() > MAX_AVATAR { return Err(LauncherError::Validation("invalid avatar length".into())); }
    let mut bytes = Vec::with_capacity(312 + avatar.len());
    bytes.extend_from_slice(b"NPF1");
    bytes.extend_from_slice(&(288u32 + avatar.len() as u32).to_le_bytes());
    bytes.extend_from_slice(b"NLUPD01\0");
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&3u32.to_le_bytes()); // Name AND avatar, independent of subscription.
    bytes.extend_from_slice(&(avatar.len() as u64).to_le_bytes());
    let digest = Sha256::digest(avatar);
    bytes.extend_from_slice(&digest[..8]); // Content ID invalidates the game's image cache.
    bytes.extend_from_slice(&name_bytes(name)?);
    bytes.extend_from_slice(avatar);
    bytes.extend_from_slice(b"NPX1");
    bytes.extend_from_slice(&1u32.to_le_bytes()); // Explicit subscription override.
    bytes.extend_from_slice(&expiry.unwrap_or(0).to_le_bytes());
    Ok(bytes)
}

pub fn encode_live_profile(name: &str, avatar: &[u8], revision: u64) -> Result<Vec<u8>, LauncherError> {
    if revision == 0 || avatar.is_empty() || avatar.len() > MAX_AVATAR { return Err(LauncherError::Validation("invalid live profile".into())); }
    let mut bytes = Vec::with_capacity(304 + avatar.len());
    bytes.extend_from_slice(b"NWPSYNC1");
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&(304u32 + avatar.len() as u32).to_le_bytes());
    for _ in 0..3 { bytes.extend_from_slice(&revision.to_le_bytes()); }
    bytes.extend_from_slice(&(avatar.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&name_bytes(name)?);
    bytes.extend_from_slice(avatar);
    let crc = crc32_zeroed(&bytes, 44..48);
    bytes[44..48].copy_from_slice(&crc.to_le_bytes());
    Ok(bytes)
}

pub fn encode_subscription(expiry: Option<u64>, revision: u64) -> Vec<u8> {
    let mut bytes = vec![0u8; 32];
    bytes[..8].copy_from_slice(b"NWSUBSY1");
    bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
    bytes[16..24].copy_from_slice(&revision.max(1).to_le_bytes());
    bytes[24..32].copy_from_slice(&expiry.unwrap_or(0).to_le_bytes());
    let crc = crc32_zeroed(&bytes, 12..16);
    bytes[12..16].copy_from_slice(&crc.to_le_bytes());
    bytes
}

pub fn read_subscription(bytes: &[u8], now: u64) -> Option<Option<u64>> {
    if bytes.len() != 32 || &bytes[..8] != b"NWSUBSY1" || u32::from_le_bytes(bytes[8..12].try_into().ok()?) != 1 { return None; }
    let crc = u32::from_le_bytes(bytes[12..16].try_into().ok()?);
    if crc == crc32_zeroed(bytes, 12..16) {
        let expiry = u64::from_le_bytes(bytes[24..32].try_into().ok()?);
        return Some((expiry > 0).then_some(expiry));
    }
    // Migrate the old launcher's constant-CRC, days + saved-at layout once.
    if crc == 0x4492ef05 {
        let days = u32::from_le_bytes(bytes[16..20].try_into().ok()?);
        if days > 36500 { return None; }
        let saved = u64::from_le_bytes(bytes[24..32].try_into().ok()?);
        return Some((days > 0).then_some(saved.min(now).saturating_add(u64::from(days) * crate::subscription::DAY)));
    }
    None
}

#[derive(Debug)]
pub struct LiveProfile {
    pub revision: u64,
    pub name_revision: u64,
    pub avatar_revision: u64,
    pub name: String,
    pub avatar: Vec<u8>,
}

#[derive(Debug)]
pub struct LiveSubscription {
    pub revision: u64,
    pub expiry: Option<u64>,
}

fn invalid_packet(kind: &str) -> LauncherError {
    LauncherError::Validation(format!("invalid CS2 {kind} sync file; original file preserved"))
}

pub fn decode_live_profile(bytes: &[u8]) -> Result<LiveProfile, LauncherError> {
    if bytes.len() <= 304 || bytes.len() > 304 + MAX_AVATAR || &bytes[..8] != b"NWPSYNC1"
        || u32::from_le_bytes(bytes[8..12].try_into().unwrap()) != 1
        || u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize != bytes.len()
        || u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as usize != bytes.len() - 304
        || u32::from_le_bytes(bytes[44..48].try_into().unwrap()) != crc32_zeroed(bytes, 44..48) {
        return Err(invalid_packet("profile"));
    }
    let revision = u64::from_le_bytes(bytes[16..24].try_into().unwrap());
    let name_revision = u64::from_le_bytes(bytes[24..32].try_into().unwrap());
    let avatar_revision = u64::from_le_bytes(bytes[32..40].try_into().unwrap());
    if revision == 0 || name_revision == 0 || avatar_revision == 0
        || name_revision > revision || avatar_revision > revision {
        return Err(invalid_packet("profile revision"));
    }
    let field = &bytes[48..304];
    let end = field.iter().position(|byte| *byte == 0).ok_or_else(|| invalid_packet("name"))?;
    let name = std::str::from_utf8(&field[..end]).map_err(|_| invalid_packet("UTF-8 name"))?;
    name_bytes(name)?;
    let avatar = bytes[304..].to_vec();
    // Validate with the same bounded decoder used for local avatar uploads.
    prepare_avatar(Some(&avatar))?;
    Ok(LiveProfile { revision, name_revision, avatar_revision, name: name.into(), avatar })
}

pub fn decode_subscription(bytes: &[u8]) -> Result<LiveSubscription, LauncherError> {
    if bytes.len() != 32 || &bytes[..8] != b"NWSUBSY1"
        || u32::from_le_bytes(bytes[8..12].try_into().unwrap()) != 1
        || u32::from_le_bytes(bytes[12..16].try_into().unwrap()) != crc32_zeroed(bytes, 12..16) {
        return Err(invalid_packet("subscription"));
    }
    let revision = u64::from_le_bytes(bytes[16..24].try_into().unwrap());
    let expiry = u64::from_le_bytes(bytes[24..32].try_into().unwrap());
    if revision == 0 || expiry > i64::MAX as u64 { return Err(invalid_packet("subscription revision")); }
    Ok(LiveSubscription { revision, expiry: (expiry != 0).then_some(expiry) })
}

pub async fn lock_files(local: &Path) -> Result<std::fs::File, LauncherError> {
    tokio::fs::create_dir_all(local).await?;
    state::acquire_file_lock(&local.join("profile-sync-v1.lock")).await
}

pub async fn read_live_files(local: &Path) -> Result<(Option<LiveProfile>, Option<LiveSubscription>), LauncherError> {
    let live = read_bounded(&local.join("profile-sync-v1.bin"), 304 + MAX_AVATAR).await?
        .map(|bytes| decode_live_profile(&bytes)).transpose()?;
    let subscription = read_bounded(&local.join("subscription-sync-v1.bin"), 32).await?
        .map(|bytes| {
            // A legacy subscription is migrated by ensure_subscription_state,
            // then replaced on the next explicit launcher profile save.
            if decode_subscription(&bytes).is_err()
                && read_subscription(&bytes, crate::subscription::now()?).is_some() {
                return Ok(None);
            }
            decode_subscription(&bytes).map(Some)
        }).transpose()?.flatten();
    Ok((live, subscription))
}

async fn read_bounded(path: &Path, max: usize) -> Result<Option<Vec<u8>>, LauncherError> {
    use tokio::io::AsyncReadExt;
    let file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut bytes).await?;
    if bytes.len() > max { return Err(invalid_packet("oversized")); }
    Ok(Some(bytes))
}

#[cfg(test)]
pub async fn write_files(root: &Path, local: &Path, name: &str, avatar: &[u8], expiry: Option<u64>) -> Result<u64, LauncherError> {
    let _lock = lock_files(local).await?;
    write_files_locked(root, local, name, avatar, expiry).await
}

// Caller holds profile-sync-v1.lock across import, canonical edits and export.
pub async fn write_files_locked(root: &Path, local: &Path, name: &str, avatar: &[u8], expiry: Option<u64>) -> Result<u64, LauncherError> {
    tokio::fs::create_dir_all(root).await?;
    tokio::fs::create_dir_all(local).await?;
    let (previous, previous_subscription) = read_live_files(local).await?;
    let old_revision = previous.map(|value| value.revision).unwrap_or(0)
        .max(previous_subscription.map(|value| value.revision).unwrap_or(0));
    let milliseconds = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| LauncherError::System(e.to_string()))?.as_millis() as u64;
    let revision = milliseconds.max(old_revision.checked_add(1).ok_or_else(|| invalid_packet("exhausted revision"))?);
    let persistent = encode_profile(name, avatar, expiry)?;
    let live = encode_live_profile(name, avatar, revision)?;
    for path in [root.join("profile.bin"), local.join("profile-settings-v1.bin"), local.join("profile-sync-v1.bin"), local.join("subscription-sync-v1.bin")] {
        let backup = path.with_extension("bin.launcher-backup");
        if !tokio::fs::try_exists(&backup).await? {
            if let Some(bytes) = read_optional(&path).await? {
                state::atomic_write(&backup, &bytes).await?;
            }
        }
    }
    state::atomic_write(&root.join("profile.bin"), &persistent).await?;
    state::atomic_write(&local.join("profile-settings-v1.bin"), &persistent).await?;
    state::atomic_write(&local.join("subscription-sync-v1.bin"), &encode_subscription(expiry, revision)).await?;
    state::atomic_write(&local.join("profile-sync-v1.bin"), &live).await?;
    Ok(revision)
}

async fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, LauncherError> {
    match tokio::fs::read(path).await {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(LauncherError::Io(format!("failed to read {}: {error}", path.display()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn game_packets_validate_lengths_revisions_names_images_and_checksums() {
        let avatar = prepare_avatar(None).unwrap();
        assert_eq!(prepare_avatar(Some(&avatar)).unwrap(), avatar);
        let bytes = encode_live_profile("Игрок", &avatar, 17).unwrap();
        let decoded = decode_live_profile(&bytes).unwrap();
        assert_eq!(decoded.name, "Игрок");
        assert_eq!((decoded.revision, decoded.name_revision, decoded.avatar_revision), (17, 17, 17));
        assert_eq!(decoded.avatar, avatar);
        for size in [0, 7, 48, 304, bytes.len() - 1] {
            assert!(decode_live_profile(&bytes[..size]).is_err());
        }
        for index in [8, 12, 16, 24, 32, 40, 44, 48, 304] {
            let mut damaged = bytes.clone();
            damaged[index] ^= 0x80;
            assert!(decode_live_profile(&damaged).is_err());
        }
        for index in [24, 32] {
            let mut invalid_revision = bytes.clone();
            invalid_revision[index..index+8].copy_from_slice(&18u64.to_le_bytes());
            let crc = crc32_zeroed(&invalid_revision, 44..48);
            invalid_revision[44..48].copy_from_slice(&crc.to_le_bytes());
            assert!(decode_live_profile(&invalid_revision).is_err());
        }
        let mut invalid_name = bytes.clone();
        invalid_name[48..304].fill(b'x');
        let crc = crc32_zeroed(&invalid_name, 44..48);
        invalid_name[44..48].copy_from_slice(&crc.to_le_bytes());
        assert!(decode_live_profile(&invalid_name).is_err());
        let mut invalid_image = bytes.clone();
        invalid_image[304..].fill(0);
        let crc = crc32_zeroed(&invalid_image, 44..48);
        invalid_image[44..48].copy_from_slice(&crc.to_le_bytes());
        assert!(decode_live_profile(&invalid_image).is_err());
        for expiry in [None, Some(999), Some(1_900_000_000)] {
            let bytes = encode_subscription(expiry, 18);
            let decoded = decode_subscription(&bytes).unwrap();
            assert_eq!(decoded.revision, 18);
            assert_eq!(decoded.expiry, expiry);
        }
        let mut zero_revision = encode_subscription(None, 1);
        zero_revision[16..24].fill(0);
        let crc = crc32_zeroed(&zero_revision, 12..16);
        zero_revision[12..16].copy_from_slice(&crc.to_le_bytes());
        assert!(decode_subscription(&zero_revision).is_err());
    }
    #[test]
    fn profile_updates_avatar_for_finite_and_lifetime_subscriptions() {
        let avatar = prepare_avatar(None).unwrap();
        for expiry in [None, Some(1_900_000_000)] {
            let bytes = encode_profile("Игрок", &avatar, expiry).unwrap();
            assert_eq!(&bytes[20..24], &3u32.to_le_bytes());
            assert_eq!(u64::from_le_bytes(bytes[24..32].try_into().unwrap()), avatar.len() as u64);
            assert_eq!(bytes.len(), 312 + avatar.len());
            assert_eq!(u64::from_le_bytes(bytes[bytes.len()-8..].try_into().unwrap()), expiry.unwrap_or(0));
            image::load_from_memory(&bytes[296..bytes.len()-16]).unwrap();
        }
    }
    #[test]
    fn live_and_subscription_checksums_cover_mutable_fields() {
        let avatar = prepare_avatar(None).unwrap();
        let mut live = encode_live_profile("Player", &avatar, 8).unwrap();
        let crc = u32::from_le_bytes(live[44..48].try_into().unwrap());
        assert_eq!(crc, crc32_zeroed(&live, 44..48));
        live[48] ^= 1;
        assert_ne!(crc, crc32_zeroed(&live, 44..48));
        for expiry in [None, Some(1_900_000_000)] {
            let mut bytes = encode_subscription(expiry, 9);
            assert_eq!(read_subscription(&bytes, 1000), Some(expiry));
            bytes[24] ^= 1;
            assert_eq!(read_subscription(&bytes, 1000), None);
        }
    }
    #[test]
    fn old_subscription_file_is_migrated_without_restoring_elapsed_days() {
        let mut bytes = [0u8; 32];
        bytes[..8].copy_from_slice(b"NWSUBSY1");
        bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&0x4492ef05u32.to_le_bytes());
        bytes[16..20].copy_from_slice(&7u32.to_le_bytes());
        bytes[24..32].copy_from_slice(&1000u64.to_le_bytes());
        let now = 1000 + 2 * crate::subscription::DAY;
        let expiry = read_subscription(&bytes, now).unwrap();
        assert_eq!(crate::subscription::remaining(expiry, now), 5);
    }
    #[test]
    fn noisy_avatar_stays_inside_the_game_limit() {
        let image = RgbImage::from_fn(256, 256, |x, y| Rgb([(x * 37 + y * 13) as u8, (x * 7 + y * 89) as u8, (x * y) as u8]));
        let mut png = Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let avatar = prepare_avatar(Some(png.get_ref())).unwrap();
        assert!(avatar.len() <= MAX_AVATAR);
        image::load_from_memory(&avatar).unwrap();
    }

    #[test]
    fn all_profile_files_update_together_and_preserve_first_backup() {
        tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap().block_on(async {
            let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let directory = std::env::temp_dir().join(format!("nl-profile-test-{}-{nonce}", std::process::id()));
            let root = directory.join("root");
            let local = directory.join("local");
            let avatar = prepare_avatar(None).unwrap();
            write_files(&root, &local, "First", &avatar, Some(1_900_000_000)).await.unwrap();
            let first = tokio::fs::read(root.join("profile.bin")).await.unwrap();
            let live_first = tokio::fs::read(local.join("profile-sync-v1.bin")).await.unwrap();
            let first_revision = u64::from_le_bytes(live_first[16..24].try_into().unwrap());
            write_files(&root, &local, "Второй", &avatar, None).await.unwrap();
            let second = tokio::fs::read(root.join("profile.bin")).await.unwrap();
            assert_eq!(second, tokio::fs::read(local.join("profile-settings-v1.bin")).await.unwrap());
            assert_eq!(first, tokio::fs::read(root.join("profile.bin.launcher-backup")).await.unwrap());
            let live = tokio::fs::read(local.join("profile-sync-v1.bin")).await.unwrap();
            assert!(u64::from_le_bytes(live[16..24].try_into().unwrap()) > first_revision);
            assert_eq!(&live[48..48+"Второй".len()], "Второй".as_bytes());
            assert_eq!(u32::from_le_bytes(live[44..48].try_into().unwrap()), crc32_zeroed(&live, 44..48));
            let sub = tokio::fs::read(local.join("subscription-sync-v1.bin")).await.unwrap();
            assert_eq!(read_subscription(&sub, 1000), Some(None));
            let resolved = directory.canonicalize().unwrap();
            assert_eq!(resolved.parent(), Some(std::env::temp_dir().canonicalize().unwrap().as_path()));
            assert!(resolved.file_name().unwrap().to_string_lossy().starts_with(&format!("nl-profile-test-{}-", std::process::id())));
            tokio::fs::remove_dir_all(resolved).await.unwrap();
        });
    }
}
