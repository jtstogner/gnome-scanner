%global debug_package %{nil}

Name:           gnome-scanner
Version:        %{?_version}%{!?_version:0.2.3}
Release:        1%{?dist}
Summary:        Linux document scanner with PDF, image, and Docling OCR export

License:        MIT
URL:            https://github.com/gnome-scanner/gnome-scanner
Source0:        gnome-scanner-staging.tar.gz

Requires:       sane-backends
Requires:       python3 >= 3.10

%description
GNOME Scanner discovers SANE flatbed and ADF scanners, provides non-destructive
page editing, exports multi-page PDFs and images, and integrates Docling OCR
for Markdown, Plain Text, structured JSON, and Searchable PDFs.

%prep
%setup -q -n gnome-scanner-staging

%install
mkdir -p %{buildroot}%{_bindir}
mkdir -p %{buildroot}%{_datadir}/gnome-scanner/python
mkdir -p %{buildroot}%{_datadir}/applications
mkdir -p %{buildroot}%{_datadir}/metainfo
mkdir -p %{buildroot}%{_datadir}/icons/hicolor/scalable/apps
mkdir -p %{buildroot}%{_datadir}/icons/hicolor/256x256/apps

install -m 0755 bin/gnome-scanner %{buildroot}%{_bindir}/gnome-scanner
install -m 0755 bin/gnome-scanner-setup-ocr %{buildroot}%{_bindir}/gnome-scanner-setup-ocr
cp -r python/* %{buildroot}%{_datadir}/gnome-scanner/python/
install -m 0644 share/applications/io.github.gnome_scanner.GnomeScanner.desktop \
    %{buildroot}%{_datadir}/applications/io.github.gnome_scanner.GnomeScanner.desktop
install -m 0644 share/metainfo/io.github.gnome_scanner.GnomeScanner.metainfo.xml \
    %{buildroot}%{_datadir}/metainfo/io.github.gnome_scanner.GnomeScanner.metainfo.xml
install -m 0644 share/icons/hicolor/scalable/apps/io.github.gnome_scanner.GnomeScanner.svg \
    %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/io.github.gnome_scanner.GnomeScanner.svg
install -m 0644 share/icons/hicolor/256x256/apps/io.github.gnome_scanner.GnomeScanner.png \
    %{buildroot}%{_datadir}/icons/hicolor/256x256/apps/io.github.gnome_scanner.GnomeScanner.png

%files
%{_bindir}/gnome-scanner
%{_bindir}/gnome-scanner-setup-ocr
%{_datadir}/gnome-scanner/python
%{_datadir}/applications/io.github.gnome_scanner.GnomeScanner.desktop
%{_datadir}/metainfo/io.github.gnome_scanner.GnomeScanner.metainfo.xml
%{_datadir}/icons/hicolor/scalable/apps/io.github.gnome_scanner.GnomeScanner.svg
%{_datadir}/icons/hicolor/256x256/apps/io.github.gnome_scanner.GnomeScanner.png

%changelog
* Fri Dec 25 2026 gnome-scanner contributors <maintainers@gnome-scanner.local> - 0.2.3-1
- Fix progressive width creep in the left pages sidebar and right inspector panel during canvas mouse movement

* Fri Dec 18 2026 gnome-scanner contributors <maintainers@gnome-scanner.local> - 0.2.2-1
- Patch release to verify post-update restart functionality after package installation

* Fri Dec 18 2026 gnome-scanner contributors <maintainers@gnome-scanner.local> - 0.2.1-1
- Fix post-update restart executable resolution for Linux (deleted) and package-manager temp paths, plus Flatpak host relaunch

* Fri Dec 18 2026 gnome-scanner contributors <maintainers@gnome-scanner.local> - 0.2.0-1
- Direct libsane backend with clean stdout, Scan Image/Document workflows, fast cached startup, progressive live preview, background decoding, parallel rendering, warm Docling OCR worker, Before/After compare, cursor-centered zoom, sidebar multi-select, Book Split, Auto-PII/Redact All, Signature & Date Stamp, shortcuts dialog, and .gscan session bundles

* Fri Dec 18 2026 gnome-scanner contributors <maintainers@gnome-scanner.local> - 0.1.4-1
- Background scanner discovery on launch, multi-backend deduplication, scanimage -A capability querying, airscan slot retries, and 1200 DPI fixes

* Tue Dec 15 2026 gnome-scanner contributors <maintainers@gnome-scanner.local> - 0.1.3-1
- Patch release to verify in-app automatic package download and installation

* Tue Dec 15 2026 gnome-scanner contributors <maintainers@gnome-scanner.local> - 0.1.2-1
- Add automatic package-manager installation with OS password prompt and selectable package manager for .deb/.rpm/.flatpak updates

* Tue Dec 15 2026 gnome-scanner contributors <maintainers@gnome-scanner.local> - 0.1.1-1
- Filter leaked SANE stdout binary noise from scanner device list

* Tue Dec 15 2026 gnome-scanner contributors <maintainers@gnome-scanner.local> - 0.1.0-1
- Beta release with GitHub Releases updater, preview/region scanning, presets editor, dewarp, redaction/highlight annotations, despeckle/bleed-through cleanup, OCR search, CSV/XLSX table export, PDF AES-256 encryption, print/email, and watch folder/Paperless-ngx integrations

* Mon Dec 14 2026 gnome-scanner contributors <maintainers@gnome-scanner.local> - 0.0.2-1
- Responsive proxy-cached page editing and cropping and faster image transforms

* Mon Dec 14 2026 gnome-scanner contributors <maintainers@gnome-scanner.local> - 0.0.1-1
- Initial release
