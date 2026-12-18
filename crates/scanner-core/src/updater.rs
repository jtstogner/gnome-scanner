use crate::error::{Result, ScannerError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DEFAULT_GITHUB_REPO: &str = "jtstogner/gnome-scanner";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Detected installation packaging method on the local Linux system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallMethod {
    AppImage,
    StandaloneBinary,
    DebianPackage,
    RpmPackage,
    Flatpak,
}

impl InstallMethod {
    pub fn label(self) -> &'static str {
        match self {
            Self::AppImage => "AppImage",
            Self::StandaloneBinary => "Standalone / Cargo / Tarball Binary",
            Self::DebianPackage => "Debian / Ubuntu (.deb)",
            Self::RpmPackage => "Fedora / RHEL (.rpm)",
            Self::Flatpak => "Flatpak",
        }
    }

    pub fn supports_in_place_update(self) -> bool {
        matches!(self, Self::AppImage | Self::StandaloneBinary)
    }
}

/// Resolved command plan for automatically installing a downloaded `.deb`, `.rpm`, or `.flatpak` update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageInstallPlan {
    pub program: String,
    pub args: Vec<String>,
    pub manager_label: String,
    pub uses_privilege_prompt: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub version: String,
    pub html_url: String,
    pub body: String,
    pub published_at: Option<String>,
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest: ReleaseInfo,
    pub update_available: bool,
    pub install_method: InstallMethod,
    pub recommended_asset: Option<ReleaseAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInstallOutcome {
    pub version: String,
    pub installed_in_place: bool,
    pub target_path: PathBuf,
    pub message: String,
    pub restart_executable: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
struct GithubReleasePayload {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

/// Returns the GitHub `owner/repo` queried for updates (`GNOME_SCANNER_UPDATE_REPO` override allowed).
pub fn target_github_repo() -> String {
    if let Ok(custom) = std::env::var("GNOME_SCANNER_UPDATE_REPO") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    DEFAULT_GITHUB_REPO.to_string()
}

/// Parses a version string or tag (e.g., `"v0.0.3"` or `"0.0.3"`) as SemVer.
pub fn parse_version(tag: &str) -> Result<semver::Version> {
    let cleaned = tag.trim().trim_start_matches(['v', 'V']);
    semver::Version::parse(cleaned).map_err(|err| {
        ScannerError::UpdateFailed(format!("Invalid semantic version '{tag}': {err}"))
    })
}

/// Returns `true` when `candidate` is strictly newer than `current`.
pub fn is_newer_version(current: &str, candidate: &str) -> Result<bool> {
    Ok(parse_version(candidate)? > parse_version(current)?)
}

fn is_dir_writable(dir: &Path) -> bool {
    tempfile::NamedTempFile::new_in(dir).is_ok()
}

/// Cleans Linux `/proc/self/exe` suffixes left after an in-place binary or package upgrade
/// (e.g. `/usr/bin/gnome-scanner (deleted)` or `/usr/bin/gnome-scanner.dpkg-tmp (deleted)`).
pub fn strip_deleted_exe_suffix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let Some(without_deleted) = raw.strip_suffix(" (deleted)") else {
        return path.to_path_buf();
    };
    let cleaned = without_deleted
        .strip_suffix(".dpkg-tmp")
        .or_else(|| without_deleted.strip_suffix(".dpkg-new"))
        .or_else(|| without_deleted.strip_suffix(".dpkg-old"))
        .or_else(|| without_deleted.strip_suffix(".rpmnew"))
        .unwrap_or(without_deleted);
    PathBuf::from(cleaned)
}

/// Resolves an existing executable path to relaunch after an update replaces the running binary.
pub fn resolve_restart_executable(
    preferred: Option<&Path>,
    method: InstallMethod,
) -> Option<PathBuf> {
    if method == InstallMethod::AppImage {
        if let Some(appimage) = std::env::var_os("APPIMAGE").map(PathBuf::from) {
            if appimage.is_file() {
                return Some(appimage);
            }
        }
        return preferred
            .map(strip_deleted_exe_suffix)
            .filter(|p| p.is_file());
    }

    if let Some(cleaned) = preferred.map(strip_deleted_exe_suffix) {
        if cleaned.is_file() {
            return Some(cleaned);
        }
    }
    if let Ok(cur) = std::env::current_exe() {
        let cleaned = strip_deleted_exe_suffix(&cur);
        if cleaned.is_file() {
            return Some(cleaned);
        }
    }
    if let Some(found) = find_in_path("gnome-scanner") {
        if found.is_file() {
            return Some(found);
        }
    }
    for candidate in ["/usr/bin/gnome-scanner", "/usr/local/bin/gnome-scanner"] {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

/// Spawns the newly installed `gnome-scanner` executable (or Flatpak app on host).
pub fn relaunch_updated_executable(restart_executable: &Path) -> Result<()> {
    let in_flatpak =
        std::env::var_os("FLATPAK_ID").is_some() || Path::new("/.flatpak-info").exists();
    if in_flatpak {
        if let Some(spawn) = find_in_path("flatpak-spawn") {
            return Command::new(spawn)
                .args([
                    "--host",
                    "flatpak",
                    "run",
                    "io.github.gnome_scanner.GnomeScanner",
                ])
                .spawn()
                .map(|_| ())
                .map_err(|err| {
                    ScannerError::UpdateFailed(format!("Failed to relaunch Flatpak app: {err}"))
                });
        }
    }

    let method = detect_install_method();
    let exe = resolve_restart_executable(Some(restart_executable), method)
        .unwrap_or_else(|| strip_deleted_exe_suffix(restart_executable));
    Command::new(&exe).spawn().map(|_| ()).map_err(|err| {
        ScannerError::UpdateFailed(format!(
            "Updated binary saved, but failed to relaunch '{}': {err}",
            exe.display()
        ))
    })
}

/// Infers how this executable was installed so updates pick the matching GitHub Release artifact.
pub fn detect_install_method() -> InstallMethod {
    if std::env::var_os("APPIMAGE").is_some() {
        return InstallMethod::AppImage;
    }
    if std::env::var_os("FLATPAK_ID").is_some() || Path::new("/.flatpak-info").exists() {
        return InstallMethod::Flatpak;
    }

    if let Ok(exe) = std::env::current_exe().map(|p| strip_deleted_exe_suffix(&p)) {
        if let Some(parent) = exe.parent() {
            if is_dir_writable(parent) {
                return InstallMethod::StandaloneBinary;
            }
        }
        if let Some(dpkg) = find_in_path("dpkg") {
            if Command::new(dpkg)
                .args(["-S"])
                .arg(&exe)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
            {
                return InstallMethod::DebianPackage;
            }
        }
        if let Some(rpm) = find_in_path("rpm") {
            if Command::new(rpm)
                .args(["-qf"])
                .arg(&exe)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
            {
                return InstallMethod::RpmPackage;
            }
        }
    }

    if Path::new("/usr/bin/dpkg").exists() {
        return InstallMethod::DebianPackage;
    }
    if Path::new("/usr/bin/rpm").exists() {
        return InstallMethod::RpmPackage;
    }

    InstallMethod::StandaloneBinary
}

/// Selects the best matching release asset for `method` and `arch` (`std::env::consts::ARCH`).
pub fn select_release_asset(
    assets: &[ReleaseAsset],
    method: InstallMethod,
    arch: &str,
) -> Option<ReleaseAsset> {
    let arch_lower = arch.to_ascii_lowercase();
    let deb_arch = match arch_lower.as_str() {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    };

    match method {
        InstallMethod::AppImage => assets
            .iter()
            .find(|a| {
                let n = a.name.to_ascii_lowercase();
                n.ends_with(".appimage") && n.contains(&arch_lower)
            })
            .or_else(|| {
                assets
                    .iter()
                    .find(|a| a.name.to_ascii_lowercase().ends_with(".appimage"))
            })
            .cloned(),
        InstallMethod::StandaloneBinary => assets
            .iter()
            .find(|a| {
                let n = a.name.to_ascii_lowercase();
                n.ends_with(".tar.gz") && n.contains(&arch_lower)
            })
            .or_else(|| {
                assets
                    .iter()
                    .find(|a| a.name.to_ascii_lowercase().ends_with(".tar.gz"))
            })
            .or_else(|| {
                if arch_lower == "x86_64" {
                    assets.iter().find(|a| a.name == "gnome-scanner")
                } else {
                    None
                }
            })
            .cloned(),
        InstallMethod::DebianPackage => assets
            .iter()
            .find(|a| {
                let n = a.name.to_ascii_lowercase();
                n.ends_with(".deb") && n.contains(deb_arch)
            })
            .or_else(|| {
                assets
                    .iter()
                    .find(|a| a.name.to_ascii_lowercase().ends_with(".deb"))
            })
            .cloned(),
        InstallMethod::RpmPackage => assets
            .iter()
            .find(|a| {
                let n = a.name.to_ascii_lowercase();
                n.ends_with(".rpm") && n.contains(&arch_lower)
            })
            .or_else(|| {
                assets
                    .iter()
                    .find(|a| a.name.to_ascii_lowercase().ends_with(".rpm"))
            })
            .cloned(),
        InstallMethod::Flatpak => assets
            .iter()
            .find(|a| {
                let n = a.name.to_ascii_lowercase();
                n.ends_with(".flatpak") && n.contains(&arch_lower)
            })
            .or_else(|| {
                assets
                    .iter()
                    .find(|a| a.name.to_ascii_lowercase().ends_with(".flatpak"))
            })
            .cloned(),
    }
}

/// Parses a `SHA256SUMS.txt` file into a map of `filename -> lowercase hex digest`.
pub fn parse_sha256_sums(contents: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(raw_name) = parts.next() else {
            continue;
        };
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let clean_name = raw_name.trim_start_matches('*');
        let basename = Path::new(clean_name)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(clean_name);
        map.insert(basename.to_string(), hash.to_ascii_lowercase());
    }
    map
}

/// Computes the lowercase hex SHA-256 digest of a file.
pub fn compute_file_sha256(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65_536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

/// Verifies that `path` matches `expected_hex` (case-insensitive SHA-256).
pub fn verify_file_checksum(path: &Path, expected_hex: &str) -> Result<()> {
    let actual = compute_file_sha256(path)?;
    let expected = expected_hex.trim().to_ascii_lowercase();
    if actual != expected {
        return Err(ScannerError::UpdateFailed(format!(
            "SHA-256 checksum mismatch for {}: expected {expected}, got {actual}",
            path.display()
        )));
    }
    Ok(())
}

fn find_in_path(binary: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn http_get_text(url: &str, is_github_api: bool) -> Result<String> {
    let ua = format!("gnome-scanner/{CURRENT_VERSION}");
    if let Some(curl) = find_in_path("curl") {
        let mut cmd = Command::new(curl);
        cmd.args(["-fsSL", "--connect-timeout", "10", "--max-time", "30", "-H"])
            .arg(format!("User-Agent: {ua}"));
        if is_github_api {
            cmd.args(["-H", "Accept: application/vnd.github+json"]);
        }
        let output = cmd.arg(url).output()?;
        if output.status.success() {
            return String::from_utf8(output.stdout).map_err(|e| {
                ScannerError::UpdateFailed(format!("Invalid UTF-8 response from {url}: {e}"))
            });
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(ScannerError::UpdateFailed(if stderr.is_empty() {
            format!("HTTP request to {url} failed ({})", output.status)
        } else {
            stderr
        }));
    }

    if let Some(wget) = find_in_path("wget") {
        let mut cmd = Command::new(wget);
        cmd.args(["-qO-", "--timeout=30", "--header"])
            .arg(format!("User-Agent: {ua}"));
        if is_github_api {
            cmd.args(["--header", "Accept: application/vnd.github+json"]);
        }
        let output = cmd.arg(url).output()?;
        if output.status.success() {
            return String::from_utf8(output.stdout).map_err(|e| {
                ScannerError::UpdateFailed(format!("Invalid UTF-8 response from {url}: {e}"))
            });
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(ScannerError::UpdateFailed(if stderr.is_empty() {
            format!("HTTP request to {url} failed ({})", output.status)
        } else {
            stderr
        }));
    }

    Err(ScannerError::UpdateFailed(
        "Neither 'curl' nor 'wget' was found in PATH to check for updates.".to_string(),
    ))
}

fn http_download_file(url: &str, dest: &Path) -> Result<()> {
    let ua = format!("gnome-scanner/{CURRENT_VERSION}");
    if let Some(curl) = find_in_path("curl") {
        let output = Command::new(curl)
            .args([
                "-fsSL",
                "--connect-timeout",
                "15",
                "--max-time",
                "300",
                "-H",
            ])
            .arg(format!("User-Agent: {ua}"))
            .arg("-o")
            .arg(dest)
            .arg(url)
            .output()?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(ScannerError::UpdateFailed(if stderr.is_empty() {
            format!("Download from {url} failed ({})", output.status)
        } else {
            stderr
        }));
    }

    if let Some(wget) = find_in_path("wget") {
        let output = Command::new(wget)
            .args(["-q", "--timeout=300", "--header"])
            .arg(format!("User-Agent: {ua}"))
            .arg("-O")
            .arg(dest)
            .arg(url)
            .output()?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(ScannerError::UpdateFailed(if stderr.is_empty() {
            format!("Download from {url} failed ({})", output.status)
        } else {
            stderr
        }));
    }

    Err(ScannerError::UpdateFailed(
        "Neither 'curl' nor 'wget' was found in PATH to download updates.".to_string(),
    ))
}

/// Queries the GitHub Releases API for the latest published release of `repo`.
pub fn fetch_latest_release(repo: &str) -> Result<ReleaseInfo> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let raw = http_get_text(&url, true)?;
    let payload: GithubReleasePayload = serde_json::from_str(&raw).map_err(|err| {
        ScannerError::UpdateFailed(format!("Failed to parse GitHub Releases JSON: {err}"))
    })?;
    let parsed = parse_version(&payload.tag_name)?;
    Ok(ReleaseInfo {
        tag_name: payload.tag_name,
        version: parsed.to_string(),
        html_url: if payload.html_url.is_empty() {
            format!("https://github.com/{repo}/releases")
        } else {
            payload.html_url
        },
        body: payload.body.unwrap_or_default(),
        published_at: payload.published_at,
        assets: payload.assets,
    })
}

/// Checks GitHub Releases for updates relative to `current_version`.
pub fn check_for_updates(current_version: &str) -> Result<UpdateCheckResult> {
    let repo = target_github_repo();
    let latest = fetch_latest_release(&repo)?;
    let update_available = is_newer_version(current_version, &latest.version)?;
    let install_method = detect_install_method();
    let recommended_asset =
        select_release_asset(&latest.assets, install_method, std::env::consts::ARCH);

    Ok(UpdateCheckResult {
        current_version: parse_version(current_version)
            .map(|v| v.to_string())
            .unwrap_or_else(|_| current_version.to_string()),
        latest,
        update_available,
        install_method,
        recommended_asset,
    })
}

/// Replaces `target_exe` with `staged_src` via a sibling temp file and atomic rename, setting `0755`.
pub fn atomic_replace_executable(staged_src: &Path, target_exe: &Path) -> Result<()> {
    let parent = target_exe.parent().ok_or_else(|| {
        ScannerError::UpdateFailed(format!(
            "Target path '{}' has no parent directory",
            target_exe.display()
        ))
    })?;
    let file_name = target_exe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("gnome-scanner");
    let sibling_tmp = parent.join(format!(".{file_name}.update.tmp"));

    fs::copy(staged_src, &sibling_tmp)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o755);
        fs::set_permissions(&sibling_tmp, perms)?;
    }

    if let Err(err) = fs::rename(&sibling_tmp, target_exe) {
        let _ = fs::remove_file(&sibling_tmp);
        return Err(ScannerError::UpdateFailed(format!(
            "Failed to replace '{}': {err}",
            target_exe.display()
        )));
    }
    Ok(())
}

fn find_extracted_file(root: &Path, suffix: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if let Some(s) = path.to_str() {
                if s.ends_with(suffix) {
                    return Some(path);
                }
            }
        } else if path.is_dir() {
            if let Some(found) = find_extracted_file(&path, suffix) {
                return Some(found);
            }
        }
    }
    None
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else if ty.is_file() {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn try_refresh_tarball_siblings(extract_dir: &Path, target_exe: &Path) {
    let Some(bin_dir) = target_exe.parent() else {
        return;
    };
    if let Some(setup_ocr) = find_extracted_file(extract_dir, "/bin/gnome-scanner-setup-ocr") {
        let dst_ocr = bin_dir.join("gnome-scanner-setup-ocr");
        if dst_ocr.exists() {
            let _ = atomic_replace_executable(&setup_ocr, &dst_ocr);
        }
    }
    if let Some(prefix_dir) = bin_dir.parent() {
        let dst_py = prefix_dir.join("share/gnome-scanner/python");
        if dst_py.is_dir() && is_dir_writable(&dst_py) {
            if let Some(src_py) = find_extracted_subdir(extract_dir, "share/gnome-scanner/python") {
                let _ = copy_dir_recursive(&src_py, &dst_py);
            }
        }
    }
}

fn find_extracted_subdir(root: &Path, suffix: &str) -> Option<PathBuf> {
    for entry in fs::read_dir(root).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(s) = path.to_str() {
                if s.ends_with(suffix) {
                    return Some(path);
                }
            }
            if let Some(found) = find_extracted_subdir(&path, suffix) {
                return Some(found);
            }
        }
    }
    None
}

fn preferred_download_dir() -> PathBuf {
    dirs::download_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(std::env::temp_dir)
}

/// Returns selectable installer choices `(id, label)` for package-based installation methods.
pub fn available_package_managers(method: InstallMethod) -> Vec<(&'static str, &'static str)> {
    match method {
        InstallMethod::DebianPackage => vec![
            ("auto", "Auto (Recommended)"),
            ("apt-get", "APT (apt-get)"),
            ("apt", "APT (apt)"),
            ("dpkg", "dpkg"),
            ("software-center", "Software Center (xdg-open)"),
            ("download-only", "Download Only"),
        ],
        InstallMethod::RpmPackage => vec![
            ("auto", "Auto (Recommended)"),
            ("dnf", "DNF"),
            ("zypper", "Zypper"),
            ("yum", "YUM"),
            ("rpm", "RPM"),
            ("software-center", "Software Center (xdg-open)"),
            ("download-only", "Download Only"),
        ],
        InstallMethod::Flatpak => vec![
            ("auto", "Auto (Flatpak)"),
            ("flatpak", "Flatpak (user)"),
            ("flatpak-system", "Flatpak (system)"),
            ("software-center", "Software Center (xdg-open)"),
            ("download-only", "Download Only"),
        ],
        InstallMethod::AppImage | InstallMethod::StandaloneBinary => Vec::new(),
    }
}

fn is_graphical_session() -> bool {
    std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

fn elevate_command(
    cmd: &str,
    cmd_args: Vec<String>,
    manager_label: &str,
    has_tool: &impl Fn(&str) -> bool,
    has_graphical_session: bool,
) -> Option<PackageInstallPlan> {
    let elevator = if has_graphical_session && has_tool("pkexec") {
        "pkexec"
    } else if !has_graphical_session && has_tool("sudo") {
        "sudo"
    } else if has_tool("pkexec") {
        "pkexec"
    } else if has_tool("sudo") {
        "sudo"
    } else {
        return None;
    };

    let mut args = Vec::with_capacity(1 + cmd_args.len());
    args.push(cmd.to_string());
    args.extend(cmd_args);

    Some(PackageInstallPlan {
        program: elevator.to_string(),
        args,
        manager_label: format!("{manager_label} ({elevator})"),
        uses_privilege_prompt: true,
    })
}

/// Plans how to install a downloaded `.deb`, `.rpm`, or `.flatpak` package with password prompting when needed.
pub fn build_package_install_plan(
    method: InstallMethod,
    package_path: &Path,
    preferred_manager: Option<&str>,
    has_tool: impl Fn(&str) -> bool,
    has_graphical_session: bool,
) -> Option<PackageInstallPlan> {
    if method.supports_in_place_update() {
        return None;
    }

    let pref = preferred_manager
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "auto");

    if pref.as_deref() == Some("download-only") {
        return None;
    }

    let pkg = package_path.to_string_lossy().into_owned();

    if pref.as_deref() == Some("software-center") {
        return has_tool("xdg-open").then(|| PackageInstallPlan {
            program: "xdg-open".to_string(),
            args: vec![pkg],
            manager_label: "Software Center".to_string(),
            uses_privilege_prompt: false,
        });
    }

    match method {
        InstallMethod::DebianPackage => {
            let candidates: &[&str] = match pref.as_deref() {
                Some("apt-get") => &["apt-get"],
                Some("apt") => &["apt"],
                Some("dpkg") => &["dpkg"],
                Some(_) => &[],
                None => &["apt-get", "apt", "dpkg"],
            };
            for &mgr in candidates {
                if !has_tool(mgr) {
                    continue;
                }
                let (args, label) = match mgr {
                    "apt-get" => (
                        vec![
                            "-o".to_string(),
                            "Dpkg::Options::=--force-confdef".to_string(),
                            "-o".to_string(),
                            "Dpkg::Options::=--force-confold".to_string(),
                            "install".to_string(),
                            "-y".to_string(),
                            pkg.clone(),
                        ],
                        "apt-get",
                    ),
                    "apt" => (
                        vec!["install".to_string(), "-y".to_string(), pkg.clone()],
                        "apt",
                    ),
                    "dpkg" => (vec!["-i".to_string(), pkg.clone()], "dpkg"),
                    _ => continue,
                };
                if let Some(plan) =
                    elevate_command(mgr, args, label, &has_tool, has_graphical_session)
                {
                    return Some(plan);
                }
            }
            if pref.is_none() && has_graphical_session && has_tool("xdg-open") {
                return Some(PackageInstallPlan {
                    program: "xdg-open".to_string(),
                    args: vec![pkg],
                    manager_label: "Software Center".to_string(),
                    uses_privilege_prompt: false,
                });
            }
            None
        }
        InstallMethod::RpmPackage => {
            let candidates: &[&str] = match pref.as_deref() {
                Some("dnf") => &["dnf"],
                Some("zypper") => &["zypper"],
                Some("yum") => &["yum"],
                Some("rpm") => &["rpm"],
                Some(_) => &[],
                None => &["dnf", "zypper", "yum", "rpm"],
            };
            for &mgr in candidates {
                if !has_tool(mgr) {
                    continue;
                }
                let (args, label) = match mgr {
                    "dnf" => (
                        vec!["install".to_string(), "-y".to_string(), pkg.clone()],
                        "dnf",
                    ),
                    "zypper" => (
                        vec![
                            "--non-interactive".to_string(),
                            "install".to_string(),
                            "--allow-unsigned-rpm".to_string(),
                            pkg.clone(),
                        ],
                        "zypper",
                    ),
                    "yum" => (
                        vec!["install".to_string(), "-y".to_string(), pkg.clone()],
                        "yum",
                    ),
                    "rpm" => (vec!["-Uvh".to_string(), pkg.clone()], "rpm"),
                    _ => continue,
                };
                if let Some(plan) =
                    elevate_command(mgr, args, label, &has_tool, has_graphical_session)
                {
                    return Some(plan);
                }
            }
            if pref.is_none() && has_graphical_session && has_tool("xdg-open") {
                return Some(PackageInstallPlan {
                    program: "xdg-open".to_string(),
                    args: vec![pkg],
                    manager_label: "Software Center".to_string(),
                    uses_privilege_prompt: false,
                });
            }
            None
        }
        InstallMethod::Flatpak => match pref.as_deref() {
            Some("flatpak-system") => {
                if !has_tool("flatpak") {
                    return None;
                }
                elevate_command(
                    "flatpak",
                    vec![
                        "install".to_string(),
                        "--system".to_string(),
                        "-y".to_string(),
                        "--or-update".to_string(),
                        pkg,
                    ],
                    "flatpak --system",
                    &has_tool,
                    has_graphical_session,
                )
            }
            Some("flatpak") | None => {
                if has_tool("flatpak") {
                    Some(PackageInstallPlan {
                        program: "flatpak".to_string(),
                        args: vec![
                            "install".to_string(),
                            "--user".to_string(),
                            "-y".to_string(),
                            "--or-update".to_string(),
                            pkg,
                        ],
                        manager_label: "flatpak (user)".to_string(),
                        uses_privilege_prompt: false,
                    })
                } else if has_tool("flatpak-spawn") {
                    Some(PackageInstallPlan {
                        program: "flatpak-spawn".to_string(),
                        args: vec![
                            "--host".to_string(),
                            "flatpak".to_string(),
                            "install".to_string(),
                            "--user".to_string(),
                            "-y".to_string(),
                            "--or-update".to_string(),
                            pkg,
                        ],
                        manager_label: "flatpak (host)".to_string(),
                        uses_privilege_prompt: false,
                    })
                } else if pref.is_none() && has_graphical_session && has_tool("xdg-open") {
                    Some(PackageInstallPlan {
                        program: "xdg-open".to_string(),
                        args: vec![pkg],
                        manager_label: "Software Center".to_string(),
                        uses_privilege_prompt: false,
                    })
                } else {
                    None
                }
            }
            Some(_) => None,
        },
        InstallMethod::AppImage | InstallMethod::StandaloneBinary => None,
    }
}

/// Returns `true` when updates for `method` can be installed automatically (in-place or via package manager).
pub fn has_auto_installer(method: InstallMethod, preferred_manager: Option<&str>) -> bool {
    method.supports_in_place_update()
        || build_package_install_plan(
            method,
            Path::new("/tmp/package"),
            preferred_manager,
            |t| find_in_path(t).is_some(),
            is_graphical_session(),
        )
        .is_some()
}

/// Downloads the recommended release asset, verifies SHA-256 (when listed in `SHA256SUMS.txt`),
/// and either installs in-place (AppImage / standalone binary) or installs/saves the package.
pub fn download_and_apply_update(
    check: &UpdateCheckResult,
    on_progress: impl FnMut(&str),
) -> Result<UpdateInstallOutcome> {
    download_and_apply_update_with_installer(check, None, on_progress)
}

/// Like [`download_and_apply_update`], allowing the caller to select a preferred Linux package manager
/// (`auto`, `apt-get`, `apt`, `dpkg`, `dnf`, `zypper`, `yum`, `rpm`, `flatpak`, `flatpak-system`,
/// `software-center`, or `download-only`).
pub fn download_and_apply_update_with_installer(
    check: &UpdateCheckResult,
    preferred_manager: Option<&str>,
    mut on_progress: impl FnMut(&str),
) -> Result<UpdateInstallOutcome> {
    let asset = check.recommended_asset.as_ref().ok_or_else(|| {
        ScannerError::UpdateFailed(format!(
            "No compatible release asset found for {} ({}) in {}",
            check.install_method.label(),
            std::env::consts::ARCH,
            check.latest.tag_name
        ))
    })?;

    let work_dir = tempfile::tempdir()?;
    let download_path = work_dir.path().join(&asset.name);

    on_progress(&format!(
        "Downloading {} ({})...",
        asset.name, check.latest.tag_name
    ));
    http_download_file(&asset.browser_download_url, &download_path)?;

    if let Some(sums_asset) = check
        .latest
        .assets
        .iter()
        .find(|a| a.name == "SHA256SUMS.txt")
    {
        on_progress("Verifying SHA-256 checksum...");
        let sums_text = http_get_text(&sums_asset.browser_download_url, false)?;
        let sums = parse_sha256_sums(&sums_text);
        if let Some(expected_hex) = sums.get(&asset.name) {
            verify_file_checksum(&download_path, expected_hex)?;
        }
    }

    let pre_update_exe = std::env::current_exe()
        .ok()
        .map(|p| strip_deleted_exe_suffix(&p));

    match check.install_method {
        InstallMethod::AppImage => {
            let appimage_path =
                std::env::var_os("APPIMAGE")
                    .map(PathBuf::from)
                    .ok_or_else(|| {
                        ScannerError::UpdateFailed(
                            "APPIMAGE environment variable is not set.".to_string(),
                        )
                    })?;
            on_progress(&format!(
                "Updating AppImage at {}...",
                appimage_path.display()
            ));
            atomic_replace_executable(&download_path, &appimage_path)?;
            Ok(UpdateInstallOutcome {
                version: check.latest.version.clone(),
                installed_in_place: true,
                target_path: appimage_path.clone(),
                message: format!(
                    "Updated AppImage to v{}. Restart to run the new version.",
                    check.latest.version
                ),
                restart_executable: Some(appimage_path),
            })
        }
        InstallMethod::StandaloneBinary => {
            let target_exe = pre_update_exe
                .or_else(|| {
                    std::env::current_exe()
                        .ok()
                        .map(|p| strip_deleted_exe_suffix(&p))
                })
                .ok_or_else(|| {
                    ScannerError::UpdateFailed("Cannot locate current executable".to_string())
                })?;
            on_progress(&format!("Updating binary at {}...", target_exe.display()));

            if asset.name.to_ascii_lowercase().ends_with(".tar.gz") {
                let extract_dir = work_dir.path().join("extracted");
                fs::create_dir_all(&extract_dir)?;
                let status = Command::new("tar")
                    .arg("-xzf")
                    .arg(&download_path)
                    .arg("-C")
                    .arg(&extract_dir)
                    .status()?;
                if !status.success() {
                    return Err(ScannerError::UpdateFailed(format!(
                        "Failed to extract {} (tar exited with {status})",
                        asset.name
                    )));
                }
                let new_bin =
                    find_extracted_file(&extract_dir, "/bin/gnome-scanner").ok_or_else(|| {
                        ScannerError::UpdateFailed(format!(
                            "Archive {} did not contain bin/gnome-scanner",
                            asset.name
                        ))
                    })?;
                atomic_replace_executable(&new_bin, &target_exe)?;
                try_refresh_tarball_siblings(&extract_dir, &target_exe);
            } else {
                atomic_replace_executable(&download_path, &target_exe)?;
            }

            Ok(UpdateInstallOutcome {
                version: check.latest.version.clone(),
                installed_in_place: true,
                target_path: target_exe.clone(),
                message: format!(
                    "Updated gnome-scanner to v{}. Restart to run the new version.",
                    check.latest.version
                ),
                restart_executable: Some(target_exe),
            })
        }
        InstallMethod::DebianPackage | InstallMethod::RpmPackage | InstallMethod::Flatpak => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                // Ensure unprivileged package-manager workers (e.g. `_apt`) can traverse and read the staged file.
                let _ = fs::set_permissions(work_dir.path(), fs::Permissions::from_mode(0o755));
                let _ = fs::set_permissions(&download_path, fs::Permissions::from_mode(0o644));
            }

            let dest_path_for_copy = &download_path;
            let save_fallback_package =
                |progress: &mut dyn FnMut(&str)| -> Result<(PathBuf, String)> {
                    let dest_dir = preferred_download_dir();
                    fs::create_dir_all(&dest_dir)?;
                    let dest_path = dest_dir.join(&asset.name);
                    progress(&format!("Saving package to {}...", dest_path.display()));
                    fs::copy(dest_path_for_copy, &dest_path)?;
                    let hint = match check.install_method {
                        InstallMethod::DebianPackage => {
                            format!("sudo apt install \"{}\"", dest_path.display())
                        }
                        InstallMethod::RpmPackage => {
                            format!("sudo dnf install \"{}\"", dest_path.display())
                        }
                        InstallMethod::Flatpak => {
                            format!("flatpak install --user \"{}\"", dest_path.display())
                        }
                        _ => dest_path.display().to_string(),
                    };
                    Ok((dest_path, hint))
                };

            if let Some(plan) = build_package_install_plan(
                check.install_method,
                &download_path,
                preferred_manager,
                |t| find_in_path(t).is_some(),
                is_graphical_session(),
            ) {
                if plan.program == "xdg-open" {
                    let (dest_path, _) = save_fallback_package(&mut on_progress)?;
                    on_progress(&format!(
                        "Opening {} in Software Center...",
                        dest_path.display()
                    ));
                    Command::new(&plan.program).arg(&dest_path).spawn()?;
                    return Ok(UpdateInstallOutcome {
                        version: check.latest.version.clone(),
                        installed_in_place: false,
                        target_path: dest_path.clone(),
                        message: format!(
                            "Opened v{} in Software Center ({}). Follow the prompt to complete installation.",
                            check.latest.version,
                            dest_path.display()
                        ),
                        restart_executable: None,
                    });
                }

                if plan.uses_privilege_prompt {
                    on_progress(&format!(
                        "Installing v{} via {} (enter your password if prompted)...",
                        check.latest.version, plan.manager_label
                    ));
                } else {
                    on_progress(&format!(
                        "Installing v{} via {}...",
                        check.latest.version, plan.manager_label
                    ));
                }

                let (status, stderr) = if plan.program == "sudo" {
                    let status = Command::new(&plan.program).args(&plan.args).status()?;
                    (status, String::new())
                } else {
                    let output = Command::new(&plan.program).args(&plan.args).output()?;
                    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                    (output.status, stderr)
                };

                if status.success() {
                    let exe_path =
                        resolve_restart_executable(pre_update_exe.as_deref(), check.install_method);
                    return Ok(UpdateInstallOutcome {
                        version: check.latest.version.clone(),
                        installed_in_place: true,
                        target_path: exe_path.clone().unwrap_or_else(|| download_path.clone()),
                        message: format!(
                            "Installed v{} via {}. Restart to run the new version.",
                            check.latest.version, plan.manager_label
                        ),
                        restart_executable: exe_path,
                    });
                }

                let (dest_path, install_hint) = save_fallback_package(&mut on_progress)?;
                if plan.program == "pkexec" && status.code() == Some(126) {
                    return Ok(UpdateInstallOutcome {
                        version: check.latest.version.clone(),
                        installed_in_place: false,
                        target_path: dest_path.clone(),
                        message: format!(
                            "Password prompt cancelled. Saved v{} to {}. Install manually with: {install_hint}",
                            check.latest.version,
                            dest_path.display()
                        ),
                        restart_executable: None,
                    });
                }

                let detail = if stderr.is_empty() {
                    format!("exited with {status}")
                } else {
                    stderr
                };
                return Err(ScannerError::UpdateFailed(format!(
                    "Automatic install via {} failed ({detail}). Package saved to {}; install manually with: {install_hint}",
                    plan.manager_label,
                    dest_path.display()
                )));
            }

            let (dest_path, install_hint) = save_fallback_package(&mut on_progress)?;
            Ok(UpdateInstallOutcome {
                version: check.latest.version.clone(),
                installed_in_place: false,
                target_path: dest_path.clone(),
                message: format!(
                    "Downloaded v{} to {}. Install with: {install_hint}",
                    check.latest.version,
                    dest_path.display()
                ),
                restart_executable: None,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_assets() -> Vec<ReleaseAsset> {
        vec![
            ReleaseAsset {
                name: "gnome-scanner".into(),
                browser_download_url: "https://example.com/gnome-scanner".into(),
                size: 100,
            },
            ReleaseAsset {
                name: "gnome-scanner-0.0.4-linux-x86_64.tar.gz".into(),
                browser_download_url: "https://example.com/tar.gz".into(),
                size: 200,
            },
            ReleaseAsset {
                name: "gnome-scanner_0.0.4_amd64.deb".into(),
                browser_download_url: "https://example.com/deb".into(),
                size: 300,
            },
            ReleaseAsset {
                name: "gnome-scanner-0.0.4-1.fc41.x86_64.rpm".into(),
                browser_download_url: "https://example.com/rpm".into(),
                size: 400,
            },
            ReleaseAsset {
                name: "gnome-scanner-0.0.4-x86_64.flatpak".into(),
                browser_download_url: "https://example.com/flatpak".into(),
                size: 500,
            },
            ReleaseAsset {
                name: "GNOME_Scanner-0.0.4-x86_64.AppImage".into(),
                browser_download_url: "https://example.com/appimage".into(),
                size: 600,
            },
            ReleaseAsset {
                name: "SHA256SUMS.txt".into(),
                browser_download_url: "https://example.com/SHA256SUMS.txt".into(),
                size: 700,
            },
        ]
    }

    #[test]
    fn parses_and_compares_semver_tags() {
        assert_eq!(
            parse_version("v0.0.3").unwrap(),
            semver::Version::new(0, 0, 3)
        );
        assert_eq!(
            parse_version("V1.2.3").unwrap(),
            semver::Version::new(1, 2, 3)
        );
        assert!(is_newer_version("0.0.3", "v0.0.4").unwrap());
        assert!(!is_newer_version("0.0.3", "v0.0.3").unwrap());
        assert!(!is_newer_version("0.1.0", "v0.0.9").unwrap());
        assert!(parse_version("not-a-version").is_err());
    }

    #[test]
    fn selects_matching_release_assets_for_install_methods() {
        let assets = sample_assets();
        assert_eq!(
            select_release_asset(&assets, InstallMethod::AppImage, "x86_64")
                .unwrap()
                .name,
            "GNOME_Scanner-0.0.4-x86_64.AppImage"
        );
        assert_eq!(
            select_release_asset(&assets, InstallMethod::StandaloneBinary, "x86_64")
                .unwrap()
                .name,
            "gnome-scanner-0.0.4-linux-x86_64.tar.gz"
        );
        assert_eq!(
            select_release_asset(&assets, InstallMethod::DebianPackage, "x86_64")
                .unwrap()
                .name,
            "gnome-scanner_0.0.4_amd64.deb"
        );
        assert_eq!(
            select_release_asset(&assets, InstallMethod::RpmPackage, "x86_64")
                .unwrap()
                .name,
            "gnome-scanner-0.0.4-1.fc41.x86_64.rpm"
        );
        assert_eq!(
            select_release_asset(&assets, InstallMethod::Flatpak, "x86_64")
                .unwrap()
                .name,
            "gnome-scanner-0.0.4-x86_64.flatpak"
        );
    }

    #[test]
    fn parses_sha256_sums_and_verifies_files() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("gnome-scanner-0.0.4-linux-x86_64.tar.gz");
        fs::write(&file_path, b"hello update payload").unwrap();

        let digest = compute_file_sha256(&file_path).unwrap();
        let sums_txt = format!(
            "{digest}  dist/gnome-scanner-0.0.4-linux-x86_64.tar.gz\n\
             aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  other.deb\n"
        );
        let parsed = parse_sha256_sums(&sums_txt);
        assert_eq!(
            parsed
                .get("gnome-scanner-0.0.4-linux-x86_64.tar.gz")
                .map(String::as_str),
            Some(digest.as_str())
        );

        verify_file_checksum(&file_path, &digest).unwrap();
        let bad = "0000000000000000000000000000000000000000000000000000000000000000";
        assert!(verify_file_checksum(&file_path, bad).is_err());
    }

    #[test]
    fn atomic_replace_executable_swaps_file_with_exec_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let old_exe = dir.path().join("gnome-scanner");
        let new_exe = dir.path().join("staged_bin");
        fs::write(&old_exe, b"old-binary").unwrap();
        fs::write(&new_exe, b"new-binary-v0.0.4").unwrap();

        atomic_replace_executable(&new_exe, &old_exe).unwrap();
        assert_eq!(fs::read(&old_exe).unwrap(), b"new-binary-v0.0.4");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&old_exe).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755);
        }
    }

    #[test]
    fn plans_package_manager_installs_with_privilege_prompts() {
        let deb = Path::new("/tmp/gnome-scanner_0.1.1_amd64.deb");
        let all_deb = |t: &str| {
            matches!(
                t,
                "pkexec" | "sudo" | "apt-get" | "apt" | "dpkg" | "xdg-open"
            )
        };

        let plan_gui =
            build_package_install_plan(InstallMethod::DebianPackage, deb, None, all_deb, true)
                .unwrap();
        assert_eq!(plan_gui.program, "pkexec");
        assert_eq!(plan_gui.args[0], "apt-get");
        assert_eq!(
            plan_gui.args.last().map(String::as_str),
            Some(deb.to_str().unwrap())
        );
        assert!(plan_gui.uses_privilege_prompt);

        let plan_tty =
            build_package_install_plan(InstallMethod::DebianPackage, deb, None, all_deb, false)
                .unwrap();
        assert_eq!(plan_tty.program, "sudo");
        assert_eq!(plan_tty.args[0], "apt-get");
        assert!(plan_tty.uses_privilege_prompt);

        let plan_apt = build_package_install_plan(
            InstallMethod::DebianPackage,
            deb,
            Some("apt"),
            all_deb,
            true,
        )
        .unwrap();
        assert_eq!(
            plan_apt.args,
            vec!["apt", "install", "-y", deb.to_str().unwrap()]
        );

        let plan_dpkg = build_package_install_plan(
            InstallMethod::DebianPackage,
            deb,
            Some("dpkg"),
            all_deb,
            true,
        )
        .unwrap();
        assert_eq!(plan_dpkg.args, vec!["dpkg", "-i", deb.to_str().unwrap()]);

        let plan_xdg_fallback = build_package_install_plan(
            InstallMethod::DebianPackage,
            deb,
            None,
            |t| t == "xdg-open",
            true,
        )
        .unwrap();
        assert_eq!(plan_xdg_fallback.program, "xdg-open");
        assert!(!plan_xdg_fallback.uses_privilege_prompt);

        let rpm = Path::new("/tmp/gnome-scanner-0.1.1-1.fc41.x86_64.rpm");
        let all_rpm = |t: &str| matches!(t, "pkexec" | "sudo" | "dnf" | "zypper" | "yum" | "rpm");
        let plan_dnf =
            build_package_install_plan(InstallMethod::RpmPackage, rpm, None, all_rpm, true)
                .unwrap();
        assert_eq!(plan_dnf.program, "pkexec");
        assert_eq!(
            plan_dnf.args,
            vec!["dnf", "install", "-y", rpm.to_str().unwrap()]
        );

        let plan_zypper = build_package_install_plan(
            InstallMethod::RpmPackage,
            rpm,
            Some("zypper"),
            all_rpm,
            true,
        )
        .unwrap();
        assert_eq!(
            plan_zypper.args,
            vec![
                "zypper",
                "--non-interactive",
                "install",
                "--allow-unsigned-rpm",
                rpm.to_str().unwrap()
            ]
        );

        let plan_rpm =
            build_package_install_plan(InstallMethod::RpmPackage, rpm, Some("rpm"), all_rpm, false)
                .unwrap();
        assert_eq!(plan_rpm.program, "sudo");
        assert_eq!(plan_rpm.args, vec!["rpm", "-Uvh", rpm.to_str().unwrap()]);

        let flatpak = Path::new("/tmp/gnome-scanner-0.1.1-x86_64.flatpak");
        let plan_fp_user = build_package_install_plan(
            InstallMethod::Flatpak,
            flatpak,
            None,
            |t| t == "flatpak",
            true,
        )
        .unwrap();
        assert_eq!(plan_fp_user.program, "flatpak");
        assert!(!plan_fp_user.uses_privilege_prompt);

        let plan_fp_sys = build_package_install_plan(
            InstallMethod::Flatpak,
            flatpak,
            Some("flatpak-system"),
            |t| matches!(t, "flatpak" | "pkexec"),
            true,
        )
        .unwrap();
        assert_eq!(plan_fp_sys.program, "pkexec");
        assert_eq!(plan_fp_sys.args[0], "flatpak");
        assert!(plan_fp_sys.uses_privilege_prompt);

        let plan_fp_host = build_package_install_plan(
            InstallMethod::Flatpak,
            flatpak,
            None,
            |t| t == "flatpak-spawn",
            true,
        )
        .unwrap();
        assert_eq!(plan_fp_host.program, "flatpak-spawn");
        assert_eq!(plan_fp_host.args[0], "--host");

        let plan_sc = build_package_install_plan(
            InstallMethod::DebianPackage,
            deb,
            Some("software-center"),
            all_deb,
            true,
        )
        .unwrap();
        assert_eq!(plan_sc.program, "xdg-open");

        assert!(build_package_install_plan(
            InstallMethod::DebianPackage,
            deb,
            Some("download-only"),
            all_deb,
            true,
        )
        .is_none());
    }

    #[test]
    fn strips_deleted_and_pkg_temp_suffixes_and_resolves_restart_exe() {
        assert_eq!(
            strip_deleted_exe_suffix(Path::new("/usr/bin/gnome-scanner (deleted)")),
            PathBuf::from("/usr/bin/gnome-scanner")
        );
        assert_eq!(
            strip_deleted_exe_suffix(Path::new("/usr/bin/gnome-scanner.dpkg-tmp (deleted)")),
            PathBuf::from("/usr/bin/gnome-scanner")
        );
        assert_eq!(
            strip_deleted_exe_suffix(Path::new("/usr/bin/gnome-scanner.dpkg-new (deleted)")),
            PathBuf::from("/usr/bin/gnome-scanner")
        );
        assert_eq!(
            strip_deleted_exe_suffix(Path::new("/usr/bin/gnome-scanner.rpmnew (deleted)")),
            PathBuf::from("/usr/bin/gnome-scanner")
        );
        assert_eq!(
            strip_deleted_exe_suffix(Path::new("/usr/local/bin/gnome-scanner")),
            PathBuf::from("/usr/local/bin/gnome-scanner")
        );

        let dir = tempfile::tempdir().unwrap();
        let real_exe = dir.path().join("gnome-scanner");
        fs::write(&real_exe, b"bin").unwrap();
        let deleted_path = PathBuf::from(format!("{} (deleted)", real_exe.display()));
        assert_eq!(
            resolve_restart_executable(Some(&deleted_path), InstallMethod::DebianPackage),
            Some(real_exe)
        );
    }
}
