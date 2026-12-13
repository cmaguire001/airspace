use std::fmt::Write as _;
use std::fs::{self, File};
use std::hint::black_box;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use airspace_model::DashboardConfig;
use rustix::fs::{Mode, OFlags, open};
#[cfg(target_os = "linux")]
use rustix::io::Errno;
#[cfg(target_os = "linux")]
use rustix::rand::{GetRandomFlags, getrandom};

use crate::{PendingFile, parent_dir, private_dir, sync_parent};

const TOKEN_BYTES: usize = 32;
const TOKEN_LEN: usize = TOKEN_BYTES * 2;

pub fn token_path(config: &DashboardConfig, state_dir: &Path) -> PathBuf {
    if config.token_file.as_os_str().is_empty() || config.token_file == Path::new("auto") {
        state_dir.join("dashboard.token")
    } else {
        config.token_file.clone()
    }
}

pub fn read_or_mint_token(path: &Path, rotate: bool) -> io::Result<String> {
    if !rotate {
        match read_token(path) {
            Ok(token) => return Ok(token),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }

    private_dir(parent_dir(path))?;
    let token = mint_token()?;
    let mut pending = PendingFile::create(path)?;
    pending.file.write_all(token.as_bytes())?;
    pending.file.sync_all()?;
    if rotate {
        pending.replace(path)?;
    } else {
        // An exclusive publication lets concurrent readers see only a complete token.
        match fs::hard_link(&pending.path, path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return read_token(path),
            Err(error) => return Err(error),
        }
    }
    drop(pending);
    sync_parent(path)?;
    Ok(token)
}

pub fn token_matches(path: &Path, presented: &str) -> bool {
    let Ok(expected) = read_token_bytes(path) else {
        return false;
    };
    if presented.len() != TOKEN_LEN || !is_lower_hex(presented.bytes()) {
        return false;
    }

    secret_eq(&expected, presented.as_bytes())
}

pub fn secret_eq(expected: &[u8], presented: &[u8]) -> bool {
    if expected.len() != presented.len() {
        return false;
    }
    // Keep the fixed-length comparison from being rewritten as an early-exit comparison.
    let mut differences = 0;
    for (left, right) in expected.iter().zip(presented) {
        differences |= black_box(left ^ right);
    }
    black_box(differences) == 0
}

fn read_token_bytes(path: &Path) -> io::Result<[u8; TOKEN_LEN]> {
    let file = File::from(open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    if !file.metadata()?.is_file() {
        return Err(invalid_token());
    }
    let mut bytes = Vec::with_capacity(TOKEN_LEN + 1);
    file.take((TOKEN_LEN + 1) as u64).read_to_end(&mut bytes)?;
    bytes.try_into().map_err(|_| invalid_token())
}

fn read_token(path: &Path) -> io::Result<String> {
    let bytes = read_token_bytes(path)?;
    if !is_lower_hex(bytes.into_iter()) {
        return Err(invalid_token());
    }
    String::from_utf8(bytes.to_vec()).map_err(|_| invalid_token())
}

fn is_lower_hex(mut bytes: impl Iterator<Item = u8>) -> bool {
    bytes.all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn invalid_token() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid dashboard token file")
}

pub fn mint_token() -> io::Result<String> {
    let mut bytes = [0; TOKEN_BYTES];
    fill_random(&mut bytes)?;
    let mut token = String::with_capacity(TOKEN_LEN);
    for byte in bytes {
        write!(token, "{byte:02x}").expect("formatting into a string cannot fail");
    }
    Ok(token)
}

#[cfg(target_os = "linux")]
fn fill_random(mut remaining: &mut [u8]) -> io::Result<()> {
    while !remaining.is_empty() {
        match getrandom(&mut *remaining, GetRandomFlags::empty()) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "getrandom returned zero bytes",
                ));
            }
            Ok(count) => remaining = &mut remaining[count..],
            Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn fill_random(bytes: &mut [u8]) -> io::Result<()> {
    File::open("/dev/urandom")?.read_exact(bytes)
}
