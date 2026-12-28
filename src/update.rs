//! Explicit self-update from the stable GitHub release. No background polling.
use super::*;
use sha2::{Digest, Sha256};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::process::Stdio;

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const API: &str = "https://api.github.com/repos/fidencio/labencio/releases/latest";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    digest: Option<String>,
}
#[derive(Clone, Debug)]
pub(super) struct Plan {
    pub version: String,
    stem: String,
    digest: String,
}

fn version(raw: &str) -> Result<[u64; 3]> {
    let fields = raw.split('.').collect::<Vec<_>>();
    ensure!(
        fields.len() == 3
            && fields.iter().all(|s| !s.is_empty()
                && s.bytes().all(|c| c.is_ascii_digit())
                && (s.len() == 1 || !s.starts_with('0'))),
        "Invalid release version"
    );
    Ok([fields[0].parse()?, fields[1].parse()?, fields[2].parse()?])
}
fn target() -> Result<&'static str> {
    match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Ok("aarch64-unknown-linux-gnu"),
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        _ => bail!("No official binary for this platform"),
    }
}
fn plan(release: Release, platform: &str, desktop: bool) -> Result<Option<Plan>> {
    ensure!(
        !release.draft && !release.prerelease,
        "Expected a stable release"
    );
    let v = release
        .tag_name
        .strip_prefix('v')
        .context("Unexpected release tag")?;
    if version(v)? <= version(CURRENT)? {
        return Ok(None);
    }
    let edition = if desktop {
        "labencio-desktop"
    } else {
        "labencio"
    };
    let stem = format!("{edition}-v{v}-{platform}");
    let filename = format!("{stem}.tar.gz");
    let asset = release
        .assets
        .iter()
        .find(|a| a.name == filename)
        .context("No matching release archive")?;
    let digest = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .context("Missing GitHub SHA-256 digest")?;
    ensure!(
        digest.len() == 64 && digest.bytes().all(|c| c.is_ascii_hexdigit()),
        "Invalid digest"
    );
    Ok(Some(Plan {
        version: v.into(),
        stem,
        digest: digest.to_ascii_lowercase(),
    }))
}
fn fetch(url: &str, limit: &str) -> Result<Vec<u8>> {
    let response = Command::new("curl")
        .args([
            "-q",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--connect-timeout",
            "10",
            "--max-time",
            "120",
            "--max-filesize",
            limit,
            "--user-agent",
            concat!("labencio/", env!("CARGO_PKG_VERSION")),
            url,
        ])
        .output()
        .context("Start curl")?;
    ensure!(
        response.status.success(),
        "GitHub download failed. {}",
        String::from_utf8_lossy(&response.stderr).trim()
    );
    Ok(response.stdout)
}
pub(super) fn check() -> Result<Option<Plan>> {
    ensure!(
        !cfg!(all(feature = "wallpaper", not(feature = "desktop"))),
        "Rebuild the custom wallpaper-only edition from source"
    );
    let platform = target()?;
    plan(
        serde_json::from_slice(&fetch(API, "2097152")?)?,
        platform,
        cfg!(all(target_os = "linux", feature = "desktop")),
    )
}
fn verify(bytes: &[u8], expected: &str) -> Result<()> {
    let actual = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    ensure!(
        actual == expected,
        "Archive checksum mismatch. Installation stopped."
    );
    Ok(())
}
pub(super) fn install(p: &Plan) -> Result<String> {
    let path = env::current_exe()?.canonicalize()?;
    let home = PathBuf::from(env::var_os("HOME").context("HOME is unset")?);
    let dest = home.join(".local/bin/labencio");
    ensure!(
        dest.canonicalize()? == path && !dest.is_symlink(),
        "Update the user installation at ~/.local/bin/labencio or use your package manager"
    );
    let before = fs::metadata(&path)?;
    let dir = path.parent().context("Missing installation directory")?;
    let url = format!(
        "https://github.com/fidencio/labencio/releases/download/v{}/{}.tar.gz",
        p.version, p.stem
    );
    let bytes = fetch(&url, "134217728")?;
    verify(&bytes, &p.digest)?;
    let mut archive = tempfile::NamedTempFile::new()?;
    archive.write_all(&bytes)?;
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    let status = Command::new("tar")
        .arg("-xOzf")
        .arg(archive.path())
        .arg(format!("{}/labencio", p.stem))
        .stdout(Stdio::from(staged.as_file().try_clone()?))
        .status()?;
    ensure!(status.success(), "Could not extract the release");
    staged.as_file_mut().sync_all()?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(
            before.permissions().mode() & 0o755,
        ))?;
    let staged = staged.into_temp_path();
    let test = Command::new(&staged)
        .arg("--version")
        .output()
        .context("Run downloaded binary")?;
    ensure!(
        test.status.success()
            && String::from_utf8_lossy(&test.stdout).trim() == format!("labencio {}", p.version),
        "Downloaded binary failed its version check. Check runtime dependencies."
    );
    let current = fs::metadata(&path)?;
    ensure!(
        (before.dev(), before.ino()) == (current.dev(), current.ino()),
        "Installation changed during download. Retry."
    );
    staged.persist(&path)?;
    let mut message = format!("Installed Labencio {}.", p.version);
    if cfg!(all(target_os = "linux", feature = "desktop")) {
        if !Command::new("systemctl")
            .args(["--user", "try-restart", "labencio-wallpaper.service"])
            .status()
            .is_ok_and(|s| s.success())
        {
            message += " Restart the wallpaper service manually.";
        }
        message += " Reopen the dashboard when ready.";
    }
    Ok(message)
}
pub(super) fn run(args: &[String]) -> Result<()> {
    ensure!(
        args.is_empty() || args == ["--check"],
        "Usage: labencio update [--check]"
    );
    match check()? {
        None => println!("Labencio {CURRENT} is up to date."),
        Some(p) if args.is_empty() => println!("{}", install(&p)?),
        Some(p) => println!(
            "Labencio {CURRENT} → {} available. Run labencio update.",
            p.version
        ),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn release(tag: &str) -> Release {
        Release {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            assets: vec![Asset {
                name: format!("labencio-desktop-{tag}-linux.tar.gz"),
                digest: Some(format!("sha256:{}", "0".repeat(64))),
            }],
        }
    }
    #[test]
    fn stable_upgrades_only() {
        assert!(version("0.10.0").unwrap() > version("0.9.9").unwrap());
        for bad in ["1.0", "01.2.3", "1.2.3-rc1", "1.2.3/other"] {
            assert!(version(bad).is_err())
        }
        assert!(plan(release("v0.0.1"), "linux", true).unwrap().is_none());
        assert!(plan(release(&format!("v{CURRENT}")), "linux", true)
            .unwrap()
            .is_none());
        let mut r = release("v99.0.0");
        r.prerelease = true;
        assert!(plan(r, "linux", true).is_err());
    }
    #[test]
    fn preserve_edition_and_require_digest() {
        assert!(plan(release("v99.0.0"), "linux", true).unwrap().is_some());
        assert!(plan(release("v99.0.0"), "linux", false).is_err());
        assert!(plan(release("v99.0.0"), "other", true).is_err());
        let mut r = release("v99.0.0");
        r.assets[0].digest = None;
        assert!(plan(r, "linux", true).is_err());
        assert!(verify(b"changed", &"0".repeat(64)).is_err());
    }
}
