//! What an incoming event does to an alarm, and when to nag. No I/O.

use chrono::{DateTime, Duration, Utc};

pub const REMIND_AFTER_MIN: i64 = 60;
pub const TICKET_AFTER_MIN: i64 = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Ok,
    Warning,
    Critical,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Warning => "warning",
            Status::Critical => "critical",
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Change {
    Open,
    Worse,
    Better,
    Clear,
    Nothing,
}

/// `current` is the status of the open alarm with the same source and ref.
pub fn change(current: Option<Status>, new: Status) -> Change {
    match (current, new) {
        (None, Status::Ok) => Change::Nothing,
        (None, _) => Change::Open,
        (Some(_), Status::Ok) => Change::Clear,
        (Some(old), new) if new > old => Change::Worse,
        (Some(old), new) if new < old => Change::Better,
        _ => Change::Nothing,
    }
}

pub fn remind(now: DateTime<Utc>, acked: bool, mailed_at: Option<DateTime<Utc>>) -> bool {
    !acked && mailed_at.is_some_and(|t| now - t >= Duration::minutes(REMIND_AFTER_MIN))
}

pub fn escalate(
    now: DateTime<Utc>,
    acked: bool,
    sent: bool,
    critical_since: Option<DateTime<Utc>>,
) -> bool {
    !acked && !sent && critical_since.is_some_and(|t| now - t >= Duration::minutes(TICKET_AFTER_MIN))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Status::*;

    #[test]
    fn events_open_change_and_clear() {
        assert_eq!(change(None, Critical), Change::Open);
        assert_eq!(change(None, Ok), Change::Nothing);
        assert_eq!(change(Some(Warning), Warning), Change::Nothing, "sent twice");
        assert_eq!(change(Some(Warning), Critical), Change::Worse);
        assert_eq!(change(Some(Critical), Warning), Change::Better);
        assert_eq!(change(Some(Critical), Ok), Change::Clear);
    }

    #[test]
    fn reminders_and_tickets_wait_and_stop_on_ack() {
        let then = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let later = |min| then + Duration::minutes(min);
        assert!(!remind(later(59), false, Some(then)));
        assert!(remind(later(60), false, Some(then)));
        assert!(!remind(later(60), true, Some(then)));
        assert!(!remind(later(60), false, None));
        assert!(!escalate(later(14), false, false, Some(then)));
        assert!(escalate(later(15), false, false, Some(then)));
        assert!(!escalate(later(15), true, false, Some(then)));
        assert!(!escalate(later(15), false, true, Some(then)));
        assert!(!escalate(later(15), false, false, None), "warnings");
    }
}
