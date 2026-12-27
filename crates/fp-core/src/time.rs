//! Now, and any other time, as the Unix time files, servers and the library
//! keep.

use std::time::{SystemTime, UNIX_EPOCH};

/// Unix seconds, now.
pub fn unix_now() -> i64 {
    unix_seconds(SystemTime::now())
}

/// Unix milliseconds, now.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// `t` in Unix seconds, negative before 1970.
pub fn unix_seconds(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn times_before_1970_are_negative() {
        let after = Duration::from_secs(90);
        assert_eq!(unix_seconds(UNIX_EPOCH + after), 90);
        assert_eq!(unix_seconds(UNIX_EPOCH - after), -90);
    }
}
