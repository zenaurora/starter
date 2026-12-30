//! Metadata belongs to the source, not the individual nodes. Provider quotas
//! and local metered traffic can differ and are intentionally shown separately.
use super::profile::{Feed, Library};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refresh {
    #[default]
    Manual,
    Hourly,
    SixHours,
    TwelveHours,
    Daily,
}

impl Refresh {
    pub const ALL: [Self; 5] = [
        Self::Manual,
        Self::Hourly,
        Self::SixHours,
        Self::TwelveHours,
        Self::Daily,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Manual => "手动更新",
            Self::Hourly => "每小时",
            Self::SixHours => "每 6 小时",
            Self::TwelveHours => "每 12 小时",
            Self::Daily => "每天",
        }
    }

    fn seconds(self) -> Option<i64> {
        Some(
            match self {
                Self::Manual => return None,
                Self::Hourly => 1,
                Self::SixHours => 6,
                Self::TwelveHours => 12,
                Self::Daily => 24,
            } * 3600,
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Metadata {
    pub refresh: Refresh,
    pub updated_at: i64,
    pub quota: Option<Quota>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quota {
    pub used: u64,
    pub limit: Option<u64>,
    pub expires: Option<i64>,
}

impl Quota {
    /// Subscription-Userinfo is optional and sometimes only contains expiry.
    /// Discard unknown keys and malformed numbers instead of retaining raw headers.
    pub(super) fn parse(header: &str) -> Option<Self> {
        let mut up = None;
        let mut down = None;
        let mut quota = Self::default();
        for part in header.split(';') {
            let Some((name, value)) = part.split_once('=') else {
                continue;
            };
            let Ok(value) = value.trim().parse::<u64>() else {
                continue;
            };
            match name.trim().to_ascii_lowercase().as_str() {
                "upload" => up = Some(value),
                "download" => down = Some(value),
                "total" if value > 0 => quota.limit = Some(value),
                "expire" if value > 0 => quota.expires = value.try_into().ok(),
                _ => {}
            }
        }
        quota.used = up.unwrap_or(0).saturating_add(down.unwrap_or(0));
        (up.is_some() || down.is_some() || quota.limit.is_some() || quota.expires.is_some())
            .then_some(quota)
    }
}

impl Library {
    /// Called only on a private draft. It becomes live after the new address
    /// has downloaded, passed Concord validation and retained every pinned ID.
    pub fn replace_url(&mut self, id: &str, text: &str) -> Result<String> {
        let url = super::subscription::subscription_url(text.trim())
            .context("请输入有效的 HTTP 或 HTTPS 订阅地址")?
            .to_string();
        ensure!(
            !self
                .feeds
                .iter()
                .any(|f| f.id != id && f.url.as_ref() == Some(&url)),
            "此地址已属于另一份订阅"
        );
        let feed = self
            .feeds
            .iter_mut()
            .find(|f| f.id == id && f.url.is_some())
            .context("只有远程订阅可以更换地址")?;
        feed.url = Some(url.clone());
        Ok(url)
    }

    pub fn edit_source(&mut self, id: &str, label: &str, refresh: Refresh) -> Result<()> {
        let feed = self
            .feeds
            .iter_mut()
            .find(|s| s.id == id)
            .context("找不到订阅或配置")?;
        let label = label.trim();
        ensure!(
            !label.is_empty()
                && !label.chars().any(char::is_control)
                && label.chars().count() <= 100
                && !label.contains("://"),
            "请输入有效的来源名称（最多 100 字）"
        );
        ensure!(
            feed.url.is_some() || refresh == Refresh::Manual,
            "本地配置不能自动更新"
        );
        feed.label = label.to_owned();
        feed.meta.refresh = refresh;
        Ok(())
    }

    pub fn merge_feed(&mut self, mut fresh: Feed) {
        if let Some(current) = self.feeds.iter_mut().find(|f| f.id == fresh.id) {
            // A remote refresh never resets the user's refresh policy or alias.
            fresh.label = current.label.clone();
            fresh.meta.refresh = current.meta.refresh;
            *current = fresh;
        } else {
            self.feeds.push(fresh);
        }
    }
}

/// A worker with no opted-in feeds and no active proxy can wait indefinitely.
/// Use wall time for persisted schedules and monotonic time for failure backoff.
#[derive(Default)]
pub(super) struct Schedule {
    retries: HashMap<String, Instant>,
}

impl Schedule {
    pub fn next<'a>(
        &self,
        data: &'a Library,
        now: Instant,
        unix: i64,
    ) -> Option<(Duration, &'a Feed)> {
        data.feeds
            .iter()
            .filter(|f| f.url.is_some())
            .filter_map(|feed| {
                let interval = feed.meta.refresh.seconds()?;
                let due = feed.meta.updated_at.saturating_add(interval);
                let seconds = due.saturating_sub(unix).clamp(0, interval);
                let retry = self
                    .retries
                    .get(&feed.id)
                    .map(|at| at.saturating_duration_since(now))
                    .unwrap_or_default();
                Some((retry.max(Duration::from_secs(seconds as u64)), feed))
            })
            .min_by_key(|(delay, _)| *delay)
    }
    pub fn attempting(&mut self, id: String, now: Instant) {
        self.retries.retain(|_, at| *at > now);
        self.retries.insert(id, now + Duration::from_secs(15 * 60));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_header_and_opt_in_refresh_are_bounded() -> Result<()> {
        let quota =
            Quota::parse("upload=20;download=100;TOTAL=400; expire=12345; unknown=abc").unwrap();
        assert_eq!(
            quota,
            Quota {
                used: 120,
                limit: Some(400),
                expires: Some(12345)
            }
        );
        assert!(Quota::parse("expire=-1;total=NaN").is_none());
        let mut lib = Library::default();
        let feed = Feed {
            plan: None,
            id: "id".into(),
            label: "Remote".into(),
            url: Some("https://example.invalid".into()),
            nodes: vec![],
            meta: Metadata {
                updated_at: 1000,
                ..Default::default()
            },
        };
        lib.merge_feed(feed.clone());
        let mut schedule = Schedule::default();
        let now = Instant::now();
        assert!(schedule.next(&lib, now, 9999).is_none());
        lib.edit_source("id", "Work", Refresh::Hourly)?;
        lib.merge_feed(feed);
        assert_eq!(lib.feeds[0].label, "Work");
        assert_eq!(
            schedule.next(&lib, now, 2000).unwrap().0,
            Duration::from_secs(2600)
        );
        assert!(schedule.next(&lib, now, 9999).unwrap().0.is_zero());
        schedule.attempting("id".into(), now);
        assert_eq!(
            schedule.next(&lib, now, 9999).unwrap().0,
            Duration::from_secs(900)
        );
        Ok(())
    }
}
