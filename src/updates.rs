mod install;

use crate::version::Version;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

pub use install::{acknowledge_startup, run_helper, take_report};
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const LATEST_RELEASE_API: &str = "https://api.github.com/repos/zenaurora/starter/releases/latest";
const MAX_DOWNLOAD: u64 = 256 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Idle,
    Checking,
    Connecting,
    UpToDate,
    Available {
        version: String,
        url: String,
        assets: Vec<Asset>,
    },
    Downloading {
        received: u64,
        total: u64,
    },
    Verifying {
        total: u64,
    },
    Preparing,
    Installing,
    Cancelled,
    Updated(String),
    Failed(String),
}

// Status can also be constructed by the UI. Keep even oversized telemetry
// in the same range as the progress bar without overflowing the product.
fn percent(received: u64, total: u64) -> u64 {
    (u128::from(received.min(total)) * 100 / u128::from(total.max(1))) as u64
}

impl Status {
    pub fn busy(&self) -> bool {
        matches!(
            self,
            Self::Checking
                | Self::Connecting
                | Self::Downloading { .. }
                | Self::Verifying { .. }
                | Self::Preparing
                | Self::Installing
        )
    }

    pub fn can_cancel(&self) -> bool {
        // ureq's synchronous connect/body read cannot be interrupted by the
        // cancellation flag. Only expose Cancel where the worker polls it.
        matches!(self, Self::Verifying { .. } | Self::Preparing)
    }

    pub fn progress(&self) -> Option<f32> {
        match self {
            Self::Downloading { received, total } if *total > 0 => {
                Some((*received as f64 / *total as f64).clamp(0.0, 1.0) as f32)
            }
            Self::Verifying { .. } | Self::Preparing | Self::Installing => Some(1.0),
            _ => None,
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Idle => "尚未检查更新".into(),
            Self::Checking => "正在连接 GitHub 检查更新…".into(),
            Self::Connecting => "正在连接 GitHub 下载服务器…".into(),
            Self::UpToDate => "已是最新版本".into(),
            Self::Available { version, .. } => format!("发现新版本 {version}"),
            Self::Downloading { total: 0, .. } => "正在准备下载…".into(),
            Self::Downloading { received, total } => format!(
                "正在下载… {}%（{:.1} / {:.1} MiB）",
                percent(*received, *total),
                *received as f64 / 1048576.,
                *total as f64 / 1048576.
            ),
            Self::Verifying { .. } => "下载完成，正在校验安装包（SHA-256）…".into(),
            Self::Preparing => "安装包已校验，正在准备安装（挂载并检查应用）…".into(),
            Self::Cancelled => "下载已取消，可重新更新".into(),
            Self::Installing => "安装助手已启动，正在替换应用并重新启动…".into(),
            Self::Updated(version) => format!("已更新到 {version}"),
            Self::Failed(error) => format!("更新失败：{error}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    pub size: u64,
    pub digest: Option<String>,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

pub fn check() -> Result<Status> {
    check_at(LATEST_RELEASE_API, CURRENT_VERSION)
}

fn agent(timeout: u64) -> ureq::Agent {
    // ureq reads HTTP_PROXY/HTTPS_PROXY/NO_PROXY when the agent is created.
    // A Finder-launched macOS app may not inherit the shell environment.
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout)))
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .build()
        .into()
}

fn check_at(endpoint: &str, current: &str) -> Result<Status> {
    let mut response = agent(15)
        .get(endpoint)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", concat!("Starter/", env!("CARGO_PKG_VERSION")))
        .call()
        .context("无法连接 GitHub，请检查网络或代理设置后重试")?;
    let body = response
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_to_string()
        .context("无法读取版本信息")?;
    release_status(&body, current)
}

fn release_status(body: &str, current: &str) -> Result<Status> {
    let release: Release = serde_json::from_str(body).context("GitHub 返回了无效的版本信息")?;
    let version = Version::parse(&release.tag_name).context("发布版本号格式不正确")?;
    let current = Version::parse(current).context("当前版本号格式不正确")?;
    if release.draft || release.prerelease || version.is_prerelease() || version <= current {
        return Ok(Status::UpToDate);
    }
    Ok(Status::Available {
        version: version.to_string(),
        url: format!(
            "https://github.com/zenaurora/starter/releases/tag/{}",
            release.tag_name
        ),
        assets: release.assets,
    })
}

fn select_asset<'a>(assets: &'a [Asset], version: &str, os: &str, arch: &str) -> Result<&'a Asset> {
    ensure!(
        Version::parse(version)?.to_string() == version,
        "版本号不规范"
    );
    let (platform, extension) = match (os, arch) {
        ("macos", "aarch64") => ("macos-arm64", "dmg"),
        ("macos", "x86_64") => ("macos-x86_64", "dmg"),
        _ => anyhow::bail!("暂不支持当前系统架构自动更新"),
    };
    let name = format!("Starter-{version}-{platform}.{extension}");
    let mut matches = assets.iter().filter(|asset| asset.name == name);
    let asset = matches
        .next()
        .context("发布尚未提供当前平台的安装包，请稍后重试")?;
    ensure!(matches.next().is_none(), "发布包含重复的安装包");
    ensure!(
        asset.size > 0 && asset.size <= MAX_DOWNLOAD,
        "安装包大小异常"
    );
    ensure!(
        asset.browser_download_url
            == format!("https://github.com/zenaurora/starter/releases/download/v{version}/{name}"),
        "安装包地址不属于官方发布"
    );
    let digest = asset
        .digest
        .as_deref()
        .and_then(|s| s.strip_prefix("sha256:"))
        .context("发布缺少 SHA-256 校验值")?;
    ensure!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "安装包校验值格式异常"
    );
    Ok(asset)
}

fn copy_verified(
    mut reader: impl Read,
    mut writer: impl Write,
    asset: &Asset,
    cancelled: &AtomicBool,
    progress: &mut impl FnMut(Status),
) -> Result<()> {
    let mut hash = Sha256::new();
    let mut received = 0u64;
    let mut last_percent = u64::MAX;
    let mut buffer = [0; 64 * 1024];
    loop {
        ensure!(!cancelled.load(Ordering::Relaxed), "下载已取消");
        let count = reader.read(&mut buffer).context("下载中断，请重试")?;
        if count == 0 {
            break;
        }
        received += count as u64;
        ensure!(
            received <= asset.size && received <= MAX_DOWNLOAD,
            "下载内容超出安装包大小"
        );
        writer.write_all(&buffer[..count])?;
        hash.update(&buffer[..count]);
        let percent = percent(received, asset.size);
        if percent != last_percent {
            progress(Status::Downloading {
                received,
                total: asset.size,
            });
            last_percent = percent;
        }
    }
    ensure!(received == asset.size, "安装包下载不完整");
    progress(Status::Verifying { total: asset.size });
    let actual = format!("sha256:{}", hex::encode(hash.finalize()));
    ensure!(
        asset
            .digest
            .as_deref()
            .is_some_and(|digest| digest.eq_ignore_ascii_case(&actual)),
        "安装包 SHA-256 校验失败，请重试"
    );
    writer.flush()?;
    ensure!(!cancelled.load(Ordering::Relaxed), "下载已取消");
    Ok(())
}

fn download(
    asset: &Asset,
    path: &Path,
    cancelled: &AtomicBool,
    progress: &mut impl FnMut(Status),
) -> Result<()> {
    ensure!(!cancelled.load(Ordering::Relaxed), "下载已取消");
    progress(Status::Connecting);
    let mut response = agent(300)
        .get(&asset.browser_download_url)
        .header("User-Agent", concat!("Starter/", env!("CARGO_PKG_VERSION")))
        .call()
        .context("无法连接 GitHub 下载服务器，请检查网络或代理设置后重试")?;
    progress(Status::Downloading {
        received: 0,
        total: asset.size,
    });
    let file = std::fs::File::create(path)?;
    copy_verified(
        response.body_mut().as_reader(),
        file,
        asset,
        cancelled,
        progress,
    )
}

/// Downloads and prepares on a worker; returns only after the helper is ready.
/// The caller may then quit. On any preparation failure, the running app stays intact.
pub fn prepare_and_launch(
    version: &str,
    assets: &[Asset],
    cancelled: &AtomicBool,
    mut progress: impl FnMut(Status),
) -> Result<()> {
    install::prepare_and_launch(version, assets, cancelled, &mut progress)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Cursor, net::TcpListener};

    fn asset(version: &str, platform: &str, extension: &str, bytes: &[u8]) -> Asset {
        let name = format!("Starter-{version}-{platform}.{extension}");
        Asset {
            browser_download_url: format!(
                "https://github.com/zenaurora/starter/releases/download/v{version}/{name}"
            ),
            name,
            size: bytes.len() as u64,
            digest: Some(format!("sha256:{}", hex::encode(Sha256::digest(bytes)))),
        }
    }

    use proptest::prelude::*;

    proptest! {
        #[test]
        fn download_status_is_bounded_and_only_interruptible_stages_cancel(
            received in any::<u64>(), total in any::<u64>()
        ) {
            let download = Status::Downloading { received, total };
            let label = download.label();
            if total == 0 {
                prop_assert!(download.progress().is_none());
            } else {
                let expected = u128::from(received.min(total)) * 100 / u128::from(total);
                prop_assert!(label.contains(&format!("{}%", expected)), "{}", label);
                prop_assert!((0.0..=1.0).contains(&download.progress().unwrap()));
            }
            for state in [
                Status::Idle,
                Status::Checking,
                Status::Connecting,
                download,
                Status::Verifying { total },
                Status::Preparing,
                Status::Installing,
                Status::Cancelled,
                Status::UpToDate,
                Status::Failed(String::new()),
            ] {
                prop_assert_eq!(
                    state.can_cancel(),
                    matches!(state, Status::Verifying { .. } | Status::Preparing)
                );
                prop_assert!(!state.can_cancel() || state.busy());
            }
        }

        #[test]
        fn release_selection_requires_a_unique_exact_target(
            version in 0u16..=u16::MAX, counts in prop::array::uniform2(0usize..4), arm in any::<bool>(),
            wrong_url in any::<bool>()
        ) {
            let v = format!("0.{version}.0");
            let mut files = Vec::new();
            for (platform, count) in ["macos-arm64", "macos-x86_64"].into_iter().zip(counts) {
                for _ in 0..count {
                    let mut item = asset(&v, platform, "dmg", b"data");
                    if wrong_url {
                        item.browser_download_url.push_str(".extra");
                    }
                    files.push(item);
                }
            }
            let arch = if arm { "aarch64" } else { "x86_64" };
            prop_assert_eq!(
                select_asset(&files, &v, "macos", arch).is_ok(),
                counts[usize::from(!arm)] == 1 && !wrong_url
            );
        }

        #[test]
        fn verification_never_accepts_a_partial_or_cancelled_copy(
            data in prop::collection::vec(any::<u8>(), 1..2048), cut in any::<usize>(),
            cancel_when_verifying in any::<bool>(), partial in any::<bool>()
        ) {
            let item = asset("0.12.0", "macos-arm64", "dmg", &data);
            let end = if partial {
                cut % data.len()
            } else {
                data.len()
            };
            let mut output = Vec::new();
            let flag = AtomicBool::new(false);
            let mut verified = false;
            let result = copy_verified(&data[..end], &mut output, &item, &flag, &mut |s| {
                if matches!(s, Status::Verifying { .. }) {
                    verified = true;
                    flag.store(cancel_when_verifying, Ordering::Relaxed);
                }
            });
            prop_assert_eq!(result.is_ok(), !partial && !cancel_when_verifying);
            prop_assert_eq!(verified, !partial);
            prop_assert_eq!(output.as_slice(), &data[..end]);
        }
    }

    #[test]
    fn chooses_exact_macos_architecture() {
        let assets = vec![
            asset("0.4.0", "macos-arm64", "dmg", b"mac"),
            asset("0.4.0", "macos-x86_64", "dmg", b"intel"),
        ];
        for (os, arch, index) in [("macos", "aarch64", 0), ("macos", "x86_64", 1)] {
            assert_eq!(
                select_asset(&assets, "0.4.0", os, arch).unwrap(),
                &assets[index]
            );
        }
        assert!(select_asset(&assets, "0.4.1", "macos", "aarch64").is_err());
        {
            let mut tampered = assets.clone();
            tampered[0].browser_download_url = "https://example.com/evil".into();
            assert!(select_asset(&tampered, "0.4.0", "macos", "aarch64").is_err());
        }
        let mut tampered = assets;
        tampered[0].digest = None;
        assert!(select_asset(&tampered, "0.4.0", "macos", "aarch64").is_err());
    }

    #[test]
    fn rejects_corrupt_truncated_oversized_or_cancelled_downloads() {
        let asset = asset("0.4.0", "macos-arm64", "dmg", b"verified");
        let cancel = AtomicBool::new(false);
        let mut output = Vec::new();
        let mut statuses = Vec::new();
        copy_verified(
            Cursor::new(b"verified"),
            &mut output,
            &asset,
            &cancel,
            &mut |status| statuses.push(status),
        )
        .unwrap();
        assert_eq!(output, b"verified");
        assert!(matches!(statuses.last(), Some(Status::Verifying { .. })));
        for bytes in [b"corrupt!".as_slice(), b"short", b"verified-long"] {
            assert!(
                copy_verified(Cursor::new(bytes), Vec::new(), &asset, &cancel, &mut |_| {})
                    .is_err()
            );
        }
        cancel.store(true, Ordering::Relaxed);
        assert!(
            copy_verified(
                Cursor::new(b"verified"),
                Vec::new(),
                &asset,
                &cancel,
                &mut |_| {}
            )
            .is_err()
        );
    }

    #[test]
    fn cancellation_is_off_for_non_interruptible_http_phases() {
        assert!(!Status::Connecting.can_cancel());
        assert!(
            !Status::Downloading {
                received: 0,
                total: 1,
            }
            .can_cancel()
        );
        assert!(Status::Verifying { total: 1 }.can_cancel());
        assert!(Status::Preparing.can_cancel());
    }

    #[test]
    fn compares_versions_and_ignores_unstable_releases() {
        for (tag, prerelease, available) in [
            ("v0.1.0", false, false),
            ("v0.0.9", false, false),
            ("v0.10.0", false, true),
            ("v0.2.0-rc1", false, false),
            ("v0.2.0", true, false),
        ] {
            let body = serde_json::json!({"tag_name": tag, "prerelease": prerelease}).to_string();
            assert_eq!(
                matches!(
                    release_status(&body, "0.1.0").unwrap(),
                    Status::Available { .. }
                ),
                available
            );
        }
        assert!(release_status(r#"{"tag_name":"invalid"}"#, "0.1.0").is_err());
        assert!(release_status("not json", "0.1.0").is_err());
    }

    #[test]
    fn checks_http_response_and_reports_network_errors() {
        for (code, body, success) in [
            ("200 OK", r#"{"tag_name":"v0.2.0"}"#, true),
            ("403 Forbidden", "rate limited", false),
            ("200 OK", "invalid", false),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let endpoint = format!("http://{}/latest", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 4096];
                let size = stream.read(&mut request).unwrap();
                assert!(
                    String::from_utf8_lossy(&request[..size])
                        .to_lowercase()
                        .contains("user-agent: starter/")
                );
                write!(
                    stream,
                    "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            });
            let result = check_at(&endpoint, "0.1.0");
            server.join().unwrap();
            assert_eq!(result.is_ok(), success);
            if success {
                assert!(
                    matches!(result.unwrap(), Status::Available { version, .. } if version == "0.2.0")
                );
            }
        }
    }
}
