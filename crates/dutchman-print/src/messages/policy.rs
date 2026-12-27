//! Quiet hours in local time and a persisted rolling-hour limit. Waiting only suspends a message task.
use super::{io, Config};
use serde::{Deserialize, Serialize};
use std::{path::Path, time::Duration};
pub(super) fn range(value: &str) -> Option<(u16, u16)> {
    fn minute(value: &str) -> Option<u16> {
        let (h, m) = value.split_once(':')?;
        if h.len() != 2 || m.len() != 2 || !h.bytes().chain(m.bytes()).all(|c| c.is_ascii_digit()) {
            return None;
        }
        let (h, m) = (h.parse::<u16>().ok()?, m.parse::<u16>().ok()?);
        (h < 24 && m < 60).then_some(h * 60 + m)
    }
    let (a, b) = value.split_once('-')?;
    Some((minute(a)?, minute(b)?))
}
fn quiet(config: &Config, now: time::OffsetDateTime) -> bool {
    let Some((a, b)) = config.quiet.as_deref().and_then(range) else {
        return false;
    };
    let n = u16::from(now.hour()) * 60 + u16::from(now.minute());
    if a > b {
        n >= a || n < b
    } else {
        n >= a && n < b
    }
}
#[derive(Default, Deserialize, Serialize)]
struct Rate {
    #[serde(default)]
    sent: Vec<i64>,
}
pub(super) fn valid_saved(bytes: &[u8]) -> bool {
    bytes.len() <= 4096 && serde_json::from_slice::<Rate>(bytes).is_ok_and(|r| r.sent.len() <= 100)
}
impl Rate {
    fn prune(&mut self, now: i64) {
        self.sent
            .retain(|s| *s <= now && now.saturating_sub(*s) < 3600);
        self.sent.sort_unstable();
        self.sent.truncate(100);
    }
    fn allowed(&mut self, config: &Config, now: time::OffsetDateTime) -> bool {
        self.prune(now.unix_timestamp());
        !quiet(config, now) && self.sent.len() < config.per_hour as usize
    }
}
pub(super) fn local_now() -> time::OffsetDateTime {
    let now = time::OffsetDateTime::now_utc();
    now.to_offset(time::UtcOffset::local_offset_at(now).unwrap_or(time::UtcOffset::UTC))
}
pub(super) async fn wait(config: &Config, root: &Path) -> bool {
    let path = root.join(format!("{}.rate", config.state_file()));
    let mut rate = io::read(&path, 4096, false)
        .await
        .ok()
        .and_then(|b| serde_json::from_slice::<Rate>(&b).ok())
        .filter(|r| r.sent.len() <= 100)
        .unwrap_or_default();
    loop {
        // Asked again each time, so that a clock change in the night is followed.
        let now = local_now();
        if rate.allowed(config, now) {
            rate.sent.push(now.unix_timestamp());
            let Ok(bytes) = serde_json::to_vec(&rate) else {
                return false;
            };
            return io::write(&path, &bytes).await.is_ok();
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn config() -> Config {
        toml::from_str(
            "kind='webhook'\naddress='http://127.0.0.1/event'\nquiet='22:00-07:00'\nper_hour=2",
        )
        .unwrap()
    }
    #[test]
    fn quiet_hours_follow_the_offset_of_the_time() {
        // 21:30 UTC is 22:30 one hour east, inside 22:00-07:00.
        let utc = time::OffsetDateTime::from_unix_timestamp(21 * 3600 + 1800).unwrap();
        assert!(!quiet(&config(), utc));
        let east = time::UtcOffset::from_hms(1, 0, 0).unwrap();
        assert!(quiet(&config(), utc.to_offset(east)));
    }
    #[test]
    fn overnight_and_hourly_limit() {
        let c = config();
        let day = time::OffsetDateTime::from_unix_timestamp(0).unwrap();
        let at = |h| day + time::Duration::hours(h);
        let mut rate = Rate::default();
        assert!(!rate.allowed(&c, at(0)));
        assert!(!rate.allowed(&c, at(6)));
        assert!(rate.allowed(&c, at(7)));
        assert!(!rate.allowed(&c, at(22)));
        rate.sent = vec![at(7).unix_timestamp(), at(7).unix_timestamp()];
        assert!(!rate.allowed(&c, at(7) + time::Duration::seconds(3599)));
        assert!(rate.allowed(&c, at(8)));
        assert_eq!(range("1:002-07:00"), None);
        assert_eq!(range("25:00-00:00"), None);
        assert_eq!(range("22:00-07:00"), Some((1320, 420)));
    }
}
