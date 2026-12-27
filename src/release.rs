use std::{cmp::Ordering, io};

use semver::Version;
use serde::Deserialize;

use crate::i18n::tr;

pub const REPOSITORY: &str = "https://github.com/Harukoto-Project/vime";
pub const LATEST: &str = "https://api.github.com/repos/Harukoto-Project/vime/releases/latest";
pub const MANIFEST: &str = "latest.json";
pub const RELEASE_LIMIT: usize = 2 * 1024 * 1024;
pub const MANIFEST_LIMIT: usize = 64 * 1024;
pub const SIDECAR_LIMIT: usize = 1024;
const PACKAGE_LIMIT: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Build {
    pub version: Version,
    pub commit: String,
    pub committed_at: Option<i64>,
    pub dev: bool,
}

impl Build {
    pub fn current() -> Self {
        Self {
            version: Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo package version"),
            commit: env!("VIME_BUILD_COMMIT").to_owned(),
            committed_at: env!("VIME_BUILD_COMMITTED_AT").parse().ok(),
            dev: env!("VIME_BUILD_DEV") == "1",
        }
    }

    pub fn label(&self) -> String {
        label(&self.version, Some(&self.commit))
    }
}

fn label(version: &Version, commit: Option<&str>) -> String {
    match commit {
        Some(commit) if is_commit(commit) => format!("{version} ({})", &commit[..7]),
        _ => version.to_string(),
    }
}

fn is_commit(value: &str) -> bool {
    (7..=40).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn same_commit(first: &str, second: &str) -> bool {
    if !is_commit(first) || !is_commit(second) {
        return false;
    }
    let (first, second) = (first.to_ascii_lowercase(), second.to_ascii_lowercase());
    first.starts_with(&second) || second.starts_with(&first)
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn missing_package() -> io::Error {
    io::Error::other(tr("Windows x64 用の更新ファイルが見つかりません"))
}

fn unverified() -> io::Error {
    io::Error::other(tr("ダウンロードしたファイルを検証できませんでした"))
}

#[derive(Debug, Deserialize)]
pub struct Release {
    pub tag_name: String,
    pub draft: bool,
    pub prerelease: bool,
    pub assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
pub struct Asset {
    pub name: String,
    pub state: String,
    pub size: u64,
    #[serde(default)]
    pub digest: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Manifest {
    pub version: String,
    pub commit: String,
    pub tag: String,
    #[serde(default)]
    pub committed_at: Option<i64>,
    pub assets: Vec<ManifestAsset>,
}

#[derive(Debug, Deserialize)]
pub struct ManifestAsset {
    pub name: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub version: Version,
    pub label: String,
    pub name: String,
    pub url: String,
    pub size: u64,
    pub checksum: Option<String>,
    pub sidecar: Option<String>,
}

pub fn parse_release(data: &[u8]) -> io::Result<Release> {
    Ok(serde_json::from_slice(data)?)
}

pub fn parse_manifest(data: &[u8]) -> io::Result<Manifest> {
    Ok(serde_json::from_slice(data)?)
}

pub fn package_name(version: &Version) -> String {
    format!("ViME-{version}-windows-x64.msi")
}

impl Release {
    pub fn is_stable(&self) -> bool {
        !self.draft && !self.prerelease && !self.tag_name.starts_with("pr-")
    }

    fn asset(&self, name: &str, limit: u64) -> Option<&Asset> {
        self.assets.iter().find(|asset| {
            asset.name == name && asset.state == "uploaded" && (1..=limit).contains(&asset.size)
        })
    }

    fn url(&self, name: &str) -> String {
        format!("{REPOSITORY}/releases/download/{}/{name}", self.tag_name).replace('+', "%2B")
    }

    pub fn manifest_url(&self) -> Option<String> {
        self.asset(MANIFEST, MANIFEST_LIMIT as u64)
            .map(|_| self.url(MANIFEST))
    }

    pub fn package(
        &self,
        manifest: Option<&Manifest>,
        build: &Build,
    ) -> io::Result<Option<Package>> {
        if !self.is_stable() {
            return Ok(None);
        }
        let tag_version = self
            .tag_name
            .strip_prefix('v')
            .and_then(|tag| Version::parse(tag).ok());
        let tag_commit = self
            .tag_name
            .strip_prefix("build-")
            .filter(|commit| is_commit(commit));
        if tag_version.is_none() && tag_commit.is_none() {
            return Err(invalid());
        }
        if tag_version
            .as_ref()
            .is_some_and(|version| !version.pre.is_empty())
        {
            return Ok(None);
        }

        let (version, commit, committed_at) = match manifest {
            Some(manifest) => {
                let version = Version::parse(&manifest.version).map_err(|_| invalid())?;
                if manifest.tag != self.tag_name
                    || !is_commit(&manifest.commit)
                    || tag_version.as_ref().is_some_and(|tag| *tag != version)
                    || tag_commit.is_some_and(|tag| !same_commit(tag, &manifest.commit))
                {
                    return Err(invalid());
                }
                (
                    version,
                    Some(manifest.commit.as_str()),
                    manifest.committed_at,
                )
            }
            None => (tag_version.ok_or_else(missing_package)?, None, None),
        };
        if !version.pre.is_empty() || !is_newer(build, &version, commit, committed_at) {
            return Ok(None);
        }

        let name = package_name(&version);
        let asset = self
            .asset(&name, PACKAGE_LIMIT)
            .ok_or_else(missing_package)?;
        let sidecar_name = format!("{name}.sha256");
        let sidecar = self
            .asset(&sidecar_name, SIDECAR_LIMIT as u64)
            .map(|_| self.url(&sidecar_name));

        let listed = match manifest {
            Some(manifest) => {
                let entry = manifest
                    .assets
                    .iter()
                    .find(|entry| entry.name == name)
                    .ok_or_else(missing_package)?;
                if entry.size != asset.size {
                    return Err(unverified());
                }
                Some(normalize_sha256(&entry.sha256)?)
            }
            None => None,
        };
        let digest = asset
            .digest
            .as_deref()
            .and_then(|digest| digest.strip_prefix("sha256:"))
            .map(normalize_sha256)
            .transpose()?;
        let checksum = match (listed, digest) {
            (Some(listed), Some(digest)) => {
                verify_sha256(&digest, Some(&listed))?;
                Some(listed)
            }
            (listed, digest) => listed.or(digest),
        };
        if checksum.is_none() && sidecar.is_none() {
            return Err(missing_package());
        }

        Ok(Some(Package {
            label: label(&version, commit),
            version,
            url: self.url(&name),
            name,
            size: asset.size,
            checksum,
            sidecar,
        }))
    }
}

impl Package {
    pub fn expected_sha256(&self, sidecar: Option<&[u8]>) -> io::Result<String> {
        let sidecar = sidecar
            .map(|data| read_checksum(data, &self.name))
            .transpose()?;
        match (&self.checksum, sidecar) {
            (Some(checksum), Some(sidecar)) => {
                verify_sha256(&sidecar, Some(checksum))?;
                Ok(checksum.clone())
            }
            (Some(checksum), None) => Ok(checksum.clone()),
            (None, Some(sidecar)) => Ok(sidecar),
            (None, None) => Err(unverified()),
        }
    }
}

pub fn is_newer(
    build: &Build,
    version: &Version,
    commit: Option<&str>,
    committed_at: Option<i64>,
) -> bool {
    if commit.is_some_and(|commit| same_commit(&build.commit, commit)) {
        return false;
    }
    match version.cmp_precedence(&build.version) {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => {
            if build.dev || commit.is_none() {
                return false;
            }
            match (committed_at, build.committed_at) {
                (Some(released), Some(current)) => released > current,
                _ => true,
            }
        }
    }
}

pub fn normalize_sha256(value: &str) -> io::Result<String> {
    if value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(value.to_ascii_lowercase())
    } else {
        Err(invalid())
    }
}

pub fn verify_sha256(actual: &str, expected: Option<&str>) -> io::Result<()> {
    let expected = expected.ok_or_else(unverified)?;
    if normalize_sha256(actual)? == normalize_sha256(expected)? {
        Ok(())
    } else {
        Err(unverified())
    }
}

pub fn read_checksum(data: &[u8], package: &str) -> io::Result<String> {
    let text = std::str::from_utf8(data).map_err(|_| invalid())?;
    let (hash, filename) = text.trim().split_once("  ").ok_or_else(invalid)?;
    if filename != package {
        return Err(invalid());
    }
    normalize_sha256(hash)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const OLD: &str = "1111111aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const NEW: &str = "2222222bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const MSI: &str = "ViME-1.2.0-windows-x64.msi";

    fn hash(digit: char) -> String {
        digit.to_string().repeat(64)
    }

    fn build(version: &str, commit: &str) -> Build {
        Build {
            version: Version::parse(version).unwrap(),
            commit: commit.to_owned(),
            committed_at: Some(100),
            dev: false,
        }
    }

    fn release(tag: &str, assets: serde_json::Value) -> Release {
        let data = json!({"tag_name": tag, "draft": false, "prerelease": false, "assets": assets});
        parse_release(data.to_string().as_bytes()).unwrap()
    }

    fn asset(name: &str, size: u64) -> serde_json::Value {
        json!({"name": name, "state": "uploaded", "size": size})
    }

    fn manifest(tag: &str, version: &str, commit: &str) -> Manifest {
        let data = json!({
            "version": version,
            "commit": commit,
            "tag": tag,
            "committed_at": 200,
            "assets": [{"name": format!("ViME-{version}-windows-x64.msi"), "sha256": hash('A'), "size": 200}]
        });
        parse_manifest(data.to_string().as_bytes()).unwrap()
    }

    fn build_release() -> Release {
        release(
            "build-2222222",
            json!([
                asset("ViME-1.2.0-windows-x64.zip", 150),
                asset(MSI, 200),
                asset(MANIFEST, 300)
            ]),
        )
    }

    #[test]
    fn parses_github_release_payloads() {
        let release = parse_release(
            br#"{"tag_name":"v1.2.0","draft":false,"prerelease":false,"body":null,
            "assets":[{"name":"latest.json","state":"uploaded","size":10,"digest":null}]}"#,
        )
        .unwrap();
        assert!(release.is_stable());
        assert_eq!(
            release.manifest_url().unwrap(),
            "https://github.com/Harukoto-Project/vime/releases/download/v1.2.0/latest.json"
        );
        assert!(parse_release(b"{}").is_err());
        assert!(parse_manifest(br#"{"version":"1.2.0"}"#).is_err());
    }

    #[test]
    fn compares_versions_and_commits() {
        let current = build("1.2.0", OLD);
        let same = Version::new(1, 2, 0);
        assert!(is_newer(&current, &Version::new(1, 3, 0), None, None));
        assert!(!is_newer(
            &current,
            &Version::new(1, 1, 0),
            Some(NEW),
            Some(200)
        ));
        assert!(!is_newer(&current, &same, None, None));
        assert!(!is_newer(&current, &same, Some(&OLD[..7]), Some(200)));
        assert!(is_newer(&current, &same, Some(NEW), Some(200)));
        assert!(!is_newer(&current, &same, Some(NEW), Some(50)));
        assert!(is_newer(&current, &same, Some(NEW), None));

        let dev = Build {
            dev: true,
            ..current
        };
        assert!(!is_newer(&dev, &same, Some(NEW), Some(200)));
        assert!(is_newer(&dev, &Version::new(1, 3, 0), Some(NEW), Some(200)));
    }

    #[test]
    fn embeds_build_information() {
        let current = Build::current();
        assert_eq!(current.version.to_string(), env!("CARGO_PKG_VERSION"));
        assert!(!current.commit.is_empty());
        assert_eq!(build("1.2.0", OLD).label(), "1.2.0 (1111111)");
        assert_eq!(build("1.2.0", "dev").label(), "1.2.0");
    }

    #[test]
    fn selects_the_windows_installer_from_commit_builds() {
        let release = build_release();
        let manifest = manifest("build-2222222", "1.2.0", NEW);
        let package = release
            .package(Some(&manifest), &build("1.2.0", OLD))
            .unwrap()
            .unwrap();
        assert_eq!(package.name, MSI);
        assert_eq!(package.size, 200);
        assert_eq!(package.label, "1.2.0 (2222222)");
        assert_eq!(package.checksum, Some(hash('a')));
        assert_eq!(
            package.url,
            format!("{REPOSITORY}/releases/download/build-2222222/{MSI}")
        );
        assert!(
            release
                .package(Some(&manifest), &build("1.2.0", NEW))
                .unwrap()
                .is_none()
        );
        assert!(release.package(None, &build("1.2.0", OLD)).is_err());
    }

    #[test]
    fn rejects_inconsistent_manifests() {
        let release = build_release();
        let current = build("1.2.0", OLD);
        for manifest in [
            manifest("build-3333333", "1.2.0", NEW),
            manifest("build-2222222", "1.2.0", OLD),
            manifest("build-2222222", "latest", NEW),
        ] {
            assert!(release.package(Some(&manifest), &current).is_err());
        }
        let mut manifest = manifest("build-2222222", "1.2.0", NEW);
        manifest.assets[0].size = 201;
        assert!(release.package(Some(&manifest), &current).is_err());
        manifest.assets.clear();
        assert!(release.package(Some(&manifest), &current).is_err());
    }

    #[test]
    fn accepts_only_newer_stable_windows_packages() {
        let mut release = release(
            "v1.2.0",
            json!([
                asset("ViME-1.2.0-windows-x64.zip", 150),
                asset("ViME-1.2.0-windows-x64.zip.sha256", 95),
                asset(MSI, 200),
                asset(&format!("{MSI}.sha256"), 95)
            ]),
        );
        let installed = build("0.9.0", OLD);
        let package = release.package(None, &installed).unwrap().unwrap();
        assert_eq!(package.version, Version::new(1, 2, 0));
        assert_eq!(package.checksum, None);
        assert!(package.sidecar.unwrap().ends_with(".msi.sha256"));
        assert!(
            release
                .package(None, &build("1.2.0", OLD))
                .unwrap()
                .is_none()
        );
        assert!(
            release
                .package(None, &build("2.0.0", OLD))
                .unwrap()
                .is_none()
        );
        release.prerelease = true;
        assert!(release.package(None, &installed).unwrap().is_none());
        release.prerelease = false;
        release.draft = true;
        assert!(release.package(None, &installed).unwrap().is_none());
        release.draft = false;
        release.assets.pop();
        assert!(release.package(None, &installed).is_err());
        release.assets[2].digest = Some(format!("sha256:{}", hash('b')));
        let package = release.package(None, &installed).unwrap().unwrap();
        assert_eq!(package.expected_sha256(None).unwrap(), hash('b'));
        release.assets[2].state = "open".into();
        assert!(release.package(None, &installed).is_err());
    }

    #[test]
    fn ignores_pull_request_releases() {
        let release = release("pr-4", json!([asset(MSI, 200), asset(MANIFEST, 300)]));
        let manifest = manifest("pr-4", "1.3.0", NEW);
        assert!(
            release
                .package(Some(&manifest), &build("1.2.0", OLD))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn verifies_sha256_and_refuses_missing_or_mismatched_checksums() {
        assert!(verify_sha256(&hash('a'), Some(&hash('A'))).is_ok());
        assert!(verify_sha256(&hash('a'), Some(&hash('b'))).is_err());
        assert!(verify_sha256(&hash('a'), None).is_err());
        assert!(verify_sha256(&hash('a'), Some("xyz")).is_err());

        let mut release = build_release();
        let manifest = manifest("build-2222222", "1.2.0", NEW);
        let current = build("1.2.0", OLD);
        let mut package = release.package(Some(&manifest), &current).unwrap().unwrap();
        let good = format!("{}  {MSI}\r\n", hash('a'));
        let bad = format!("{}  {MSI}", hash('b'));
        assert_eq!(
            package.expected_sha256(Some(good.as_bytes())).unwrap(),
            hash('a')
        );
        assert!(package.expected_sha256(Some(bad.as_bytes())).is_err());
        package.checksum = None;
        assert!(package.expected_sha256(None).is_err());

        release.assets[1].digest = Some(format!("sha256:{}", hash('b')));
        assert!(release.package(Some(&manifest), &current).is_err());
    }

    #[test]
    fn verifies_checksum_filename_and_digest_format() {
        let package = package_name(&Version::new(0, 10, 0));
        let hash = "AB".repeat(32);
        let sidecar = format!("{hash}  {package}\r\n");
        assert_eq!(
            read_checksum(sidecar.as_bytes(), &package).unwrap(),
            hash.to_lowercase()
        );
        assert!(read_checksum(sidecar.as_bytes(), "other.zip").is_err());
        assert!(read_checksum(format!("xyz  {package}").as_bytes(), &package).is_err());
    }
}
