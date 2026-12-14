//! UTC timestamps.
//!
//! Wraps [`jiff::Timestamp`] and keeps the text format the crate wrote
//! when it used `chrono`, so stored JSON and signed manifests read the
//! same as before:
//!
//! - JSON (serde) writes `2026-12-14T05:22:49.123Z`, the `Z` form;
//! - [`UtcTimestamp::to_rfc3339`] writes `2026-12-14T05:22:49.123+00:00`.
//!
//! Fractional seconds are left out when zero and otherwise written with
//! 3, 6 or 9 digits, whichever is the shortest exact form.

use std::fmt;
use std::str::FromStr;

use serde::{de, Deserialize, Deserializer, Serialize, Serializer};

/// A point in time in UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UtcTimestamp(jiff::Timestamp);

impl UtcTimestamp {
    /// The current time.
    pub fn now() -> Self {
        Self(jiff::Timestamp::now())
    }

    /// The wrapped [`jiff::Timestamp`].
    pub fn as_jiff(&self) -> jiff::Timestamp {
        self.0
    }

    /// RFC 3339 with a `+00:00` offset.
    pub fn to_rfc3339(&self) -> String {
        self.format(false)
    }

    fn format(&self, use_z: bool) -> String {
        let dt = jiff::tz::Offset::UTC.to_datetime(self.0);
        let mut out = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            dt.year(),
            dt.month(),
            dt.day(),
            dt.hour(),
            dt.minute(),
            dt.second()
        );
        let nano = dt.subsec_nanosecond();
        if nano == 0 {
        } else if nano % 1_000_000 == 0 {
            out.push_str(&format!(".{:03}", nano / 1_000_000));
        } else if nano % 1_000 == 0 {
            out.push_str(&format!(".{:06}", nano / 1_000));
        } else {
            out.push_str(&format!(".{nano:09}"));
        }
        out.push_str(if use_z { "Z" } else { "+00:00" });
        out
    }
}

impl From<jiff::Timestamp> for UtcTimestamp {
    fn from(ts: jiff::Timestamp) -> Self {
        Self(ts)
    }
}

impl fmt::Display for UtcTimestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format(true))
    }
}

impl FromStr for UtcTimestamp {
    type Err = jiff::Error;

    /// Parses RFC 3339 text with `Z` or a numeric offset.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        jiff::Timestamp::from_str(s).map(Self)
    }
}

impl Serialize for UtcTimestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for UtcTimestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> UtcTimestamp {
        s.parse().unwrap()
    }

    #[test]
    fn formats_like_chrono_serde() {
        // Expected strings are what chrono 0.4's `Serialize` wrote.
        assert_eq!(
            at("2026-12-14T05:22:49Z").to_string(),
            "2026-12-14T05:22:49Z"
        );
        assert_eq!(
            at("2026-12-14T05:22:49.5Z").to_string(),
            "2026-12-14T05:22:49.500Z"
        );
        assert_eq!(
            at("2026-12-14T05:22:49.1234Z").to_string(),
            "2026-12-14T05:22:49.123400Z"
        );
        assert_eq!(
            at("2026-12-14T05:22:49.000000001Z").to_string(),
            "2026-12-14T05:22:49.000000001Z"
        );
        assert_eq!(
            at("0099-01-02T03:04:05Z").to_string(),
            "0099-01-02T03:04:05Z"
        );
    }

    #[test]
    fn rfc3339_uses_numeric_offset_like_chrono() {
        assert_eq!(
            at("2026-12-14T05:22:49.123456Z").to_rfc3339(),
            "2026-12-14T05:22:49.123456+00:00"
        );
        assert_eq!(
            at("2026-12-14T05:22:49Z").to_rfc3339(),
            "2026-12-14T05:22:49+00:00"
        );
    }

    #[test]
    fn parses_offsets_into_utc() {
        assert_eq!(at("2026-12-14T00:22:49-05:00"), at("2026-12-14T05:22:49Z"));
        assert_eq!(
            at("2026-12-14T05:22:49.123+00:00").to_string(),
            "2026-12-14T05:22:49.123Z"
        );
    }

    #[test]
    fn serde_roundtrip_keeps_text() {
        for text in [
            "\"2026-12-14T05:22:49Z\"",
            "\"2026-12-14T05:22:49.123Z\"",
            "\"2026-12-14T05:22:49.123456Z\"",
            "\"2026-12-14T05:22:49.123456789Z\"",
        ] {
            let ts: UtcTimestamp = serde_json::from_str(text).unwrap();
            assert_eq!(serde_json::to_string(&ts).unwrap(), text);
        }
        let range: Option<(UtcTimestamp, UtcTimestamp)> =
            serde_json::from_str("[\"2026-01-01T00:00:00Z\",\"2026-12-31T23:59:59Z\"]").unwrap();
        assert!(range.unwrap().0 < range.unwrap().1);
    }

    #[test]
    fn rejects_text_without_offset() {
        assert!("2026-12-14T05:22:49".parse::<UtcTimestamp>().is_err());
        assert!(serde_json::from_str::<UtcTimestamp>("\"not a time\"").is_err());
    }

    #[test]
    fn now_is_recent() {
        let now = UtcTimestamp::now();
        assert!(now > at("2026-01-01T00:00:00Z"));
        assert!(now.to_rfc3339().ends_with("+00:00"));
    }
}
