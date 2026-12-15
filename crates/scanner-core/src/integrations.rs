use crate::error::{Result, ScannerError};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Lists available CUPS printer queue names (`lpstat -e`, falling back to `lpstat -a`).
pub fn list_printers() -> Vec<String> {
    if let Ok(out) = Command::new("lpstat").arg("-e").output() {
        if out.status.success() {
            let names: Vec<String> = String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            if !names.is_empty() {
                return names;
            }
        }
    }
    if let Ok(out) = Command::new("lpstat").arg("-a").output() {
        if out.status.success() {
            return String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|l| l.split_whitespace().next())
                .map(str::to_string)
                .collect();
        }
    }
    Vec::new()
}

/// Sends a PDF file to CUPS (`lp`, falling back to `lpr`).
pub fn print_pdf(pdf_path: &Path, printer: Option<&str>, copies: u32) -> Result<()> {
    if !pdf_path.is_file() {
        return Err(ScannerError::InvalidDocument(format!(
            "PDF file does not exist: {}",
            pdf_path.display()
        )));
    }
    let copies = copies.clamp(1, 99);

    if let Ok(output) = {
        let mut cmd = Command::new("lp");
        if let Some(p) = printer.filter(|s| !s.trim().is_empty()) {
            cmd.arg("-d").arg(p);
        }
        cmd.arg("-n").arg(copies.to_string()).arg(pdf_path).output()
    } {
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if !stderr.is_empty() {
            return Err(ScannerError::ScannerCommandFailed(stderr));
        }
    }

    let mut cmd = Command::new("lpr");
    if let Some(p) = printer.filter(|s| !s.trim().is_empty()) {
        cmd.arg("-P").arg(p);
    }
    cmd.arg(format!("-#{copies}")).arg(pdf_path);
    let output = cmd.output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(ScannerError::ScannerCommandFailed(if stderr.is_empty() {
            format!("Print command exited with {}", output.status)
        } else {
            stderr
        }));
    }
    Ok(())
}

/// Opens the desktop email client with `pdf_path` attached (`xdg-email`, falling back to `xdg-open mailto:`).
pub fn compose_email_with_attachment(pdf_path: &Path, subject: &str) -> Result<()> {
    if !pdf_path.is_file() {
        return Err(ScannerError::InvalidDocument(format!(
            "Attachment file does not exist: {}",
            pdf_path.display()
        )));
    }
    if let Ok(mut child) = Command::new("xdg-email")
        .arg("--subject")
        .arg(subject)
        .arg("--attach")
        .arg(pdf_path)
        .spawn()
    {
        match child.try_wait()? {
            None => return Ok(()),
            Some(status) if status.success() => return Ok(()),
            Some(_) => {}
        }
    }

    let mailto = format!(
        "mailto:?subject={}",
        subject.replace(' ', "%20").replace('&', "%26")
    );
    Command::new("xdg-open").arg(mailto).spawn()?;
    Ok(())
}

/// Copies a finished PDF atomically into `watch_dir/filename` via a hidden temp sibling file.
pub fn export_to_watch_folder(
    pdf_path: &Path,
    watch_dir: &Path,
    filename: &str,
) -> Result<PathBuf> {
    if !pdf_path.is_file() {
        return Err(ScannerError::InvalidDocument(format!(
            "PDF file does not exist: {}",
            pdf_path.display()
        )));
    }
    if watch_dir.as_os_str().is_empty() {
        return Err(ScannerError::InvalidDocument(
            "Watch folder path cannot be empty.".to_string(),
        ));
    }
    std::fs::create_dir_all(watch_dir)?;

    let clean_name = Path::new(filename)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("scan.pdf");
    let dest = watch_dir.join(clean_name);
    let tmp = watch_dir.join(format!(".{clean_name}.tmp"));
    std::fs::copy(pdf_path, &tmp)?;
    if let Err(err) = std::fs::rename(&tmp, &dest) {
        let _ = std::fs::remove_file(&tmp);
        return Err(ScannerError::Io(err));
    }
    Ok(dest)
}

/// Builds the Paperless-ngx document upload endpoint URL from a base server URL.
pub fn normalize_paperless_endpoint(base_url: &str) -> Result<String> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() || (!trimmed.starts_with("http://") && !trimmed.starts_with("https://")) {
        return Err(ScannerError::InvalidDocument(
            "Paperless-ngx server URL must start with http:// or https://".to_string(),
        ));
    }
    Ok(format!("{trimmed}/api/documents/post_document/"))
}

/// Uploads a PDF document to a Paperless-ngx instance via its REST API (`curl`).
pub fn upload_to_paperless_ngx(
    pdf_path: &Path,
    base_url: &str,
    api_token: &str,
    title: Option<&str>,
    tags: &[String],
) -> Result<String> {
    if !pdf_path.is_file() {
        return Err(ScannerError::InvalidDocument(format!(
            "PDF file does not exist: {}",
            pdf_path.display()
        )));
    }
    let endpoint = normalize_paperless_endpoint(base_url)?;
    let token = api_token.trim();
    if token.is_empty() {
        return Err(ScannerError::InvalidDocument(
            "Paperless-ngx API token is required.".to_string(),
        ));
    }

    let mut cmd = Command::new("curl");
    cmd.args([
        "-fsSL",
        "--connect-timeout",
        "15",
        "--max-time",
        "120",
        "-H",
    ])
    .arg(format!("Authorization: Token {token}"))
    .arg("-F")
    .arg(format!("document=@{}", pdf_path.display()));

    if let Some(t) = title.map(str::trim).filter(|s| !s.is_empty()) {
        cmd.arg("-F").arg(format!("title={t}"));
    }
    for tag in tags {
        let clean = tag.trim();
        if !clean.is_empty() {
            cmd.arg("-F").arg(format!("tags={clean}"));
        }
    }

    let output = cmd.arg(&endpoint).output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(ScannerError::ScannerCommandFailed(if stderr.is_empty() {
            format!("Paperless-ngx upload failed ({})", output.status)
        } else {
            stderr
        }));
    }
    let resp = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok(if resp.is_empty() {
        "Uploaded to Paperless-ngx".to_string()
    } else {
        format!("Uploaded to Paperless-ngx (task {resp})")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_pdf_atomically_to_watch_folder() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.pdf");
        std::fs::write(&src, b"%PDF-1.4\n%%EOF\n").unwrap();

        let watch = dir.path().join("consume");
        let out = export_to_watch_folder(&src, &watch, "2026-12-15_invoice.pdf").unwrap();
        assert_eq!(out, watch.join("2026-12-15_invoice.pdf"));
        assert_eq!(std::fs::read(&out).unwrap(), b"%PDF-1.4\n%%EOF\n");
    }

    #[test]
    fn normalizes_paperless_endpoint_urls() {
        assert_eq!(
            normalize_paperless_endpoint("https://docs.example.org/").unwrap(),
            "https://docs.example.org/api/documents/post_document/"
        );
        assert_eq!(
            normalize_paperless_endpoint("http://192.168.1.50:8000").unwrap(),
            "http://192.168.1.50:8000/api/documents/post_document/"
        );
        assert!(normalize_paperless_endpoint("not-a-url").is_err());
    }
}
