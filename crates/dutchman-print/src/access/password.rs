use aws_lc_rs::pbkdf2;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::{io::Read as _, num::NonZeroU32, path::Path};
const ROUNDS: u32 = 600_000;
const BAD: &str = "Cannot read the access password. Use a private regular UTF-8 file containing 1 to 1024 bytes, or a supported password hash.";
fn rounds() -> Result<NonZeroU32, String> {
    NonZeroU32::new(ROUNDS).ok_or_else(|| BAD.into())
}
pub(super) fn hash(password: &str) -> Result<String, String> {
    if password.is_empty() || password.len() > 1024 {
        return Err(BAD.into());
    }
    let mut salt = [0; 16];
    getrandom::fill(&mut salt).map_err(|_| "Cannot make an access password salt. Try again.")?;
    let mut output = [0; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        rounds()?,
        &salt,
        password.as_bytes(),
        &mut output,
    );
    Ok(format!(
        "pbkdf2-sha256${ROUNDS}${}${}",
        STANDARD.encode(salt),
        STANDARD.encode(output)
    ))
}
fn parse(hash: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
    if hash.len() > 160 {
        return Err(BAD.into());
    }
    let mut parts = hash.split('$');
    if parts.next() != Some("pbkdf2-sha256") || parts.next() != Some("600000") {
        return Err(BAD.into());
    }
    let salt = STANDARD.decode(parts.next().ok_or(BAD)?).map_err(|_| BAD)?;
    let key = STANDARD.decode(parts.next().ok_or(BAD)?).map_err(|_| BAD)?;
    if parts.next().is_some() || salt.len() != 16 || key.len() != 32 {
        return Err(BAD.into());
    }
    Ok((salt, key))
}
pub(super) fn validate(hash: &str) -> Result<(), String> {
    parse(hash).map(|_| ())
}
pub(super) fn verify(hash: &str, password: &str) -> bool {
    if password.is_empty() || password.len() > 1024 {
        return false;
    }
    let Ok((salt, key)) = parse(hash) else {
        return false;
    };
    let Ok(rounds) = rounds() else { return false };
    pbkdf2::verify(
        pbkdf2::PBKDF2_HMAC_SHA256,
        rounds,
        &salt,
        password.as_bytes(),
        &key,
    )
    .is_ok()
}
pub(super) fn read(path: &Path) -> Result<String, String> {
    if !std::fs::metadata(path).map_err(|_| BAD)?.is_file() {
        return Err(BAD.into());
    }
    let file = std::fs::File::open(path).map_err(|_| BAD)?;
    let metadata = file.metadata().map_err(|_| BAD)?;
    if !metadata.is_file() || metadata.len() > 1026 {
        return Err(BAD.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(BAD.into());
        }
    }
    let mut value = String::new();
    file.take(1027)
        .read_to_string(&mut value)
        .map_err(|_| BAD)?;
    let value = value
        .strip_suffix("\r\n")
        .or_else(|| value.strip_suffix('\n'))
        .unwrap_or(&value);
    if value.is_empty() || value.len() > 1024 || value.chars().any(char::is_control) {
        return Err(BAD.into());
    }
    Ok(value.into())
}

/// The salt is part of the stored verifier. This fast token is retained only in memory,
/// after a password has been verified or read from a private file at startup.
pub(super) fn token(hash: &str, password: &str) -> [u8; 32] {
    use sha2::{Digest as _, Sha256};
    let mut digest = Sha256::new();
    digest.update(hash.as_bytes());
    digest.update(password.as_bytes());
    digest.finalize().into()
}
