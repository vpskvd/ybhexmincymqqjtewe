//! Absolute expiry timestamps; zero remaining days never means lifetime.
use crate::error::LauncherError;
use serde_json::{json, Value};

pub const DAY: u64 = 86_400;

pub fn now() -> Result<u64, LauncherError> {
    Ok(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| LauncherError::System(e.to_string()))?.as_secs())
}

pub fn set_days(state: &mut Value, days: u32, now: u64) {
    state["subscription_days"] = json!(days);
    state["subscription_expires_at"] = if days == 0 { Value::Null } else { json!(now + u64::from(days) * DAY) };
}

pub fn expiry(state: &Value) -> Option<u64> {
    state.get("subscription_expires_at").and_then(Value::as_u64)
}

pub fn remaining(expiry: Option<u64>, now: u64) -> u32 {
    expiry.map(|end| end.saturating_sub(now).div_ceil(DAY).min(u32::MAX as u64) as u32).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn days_count_down_even_if_launcher_was_closed() {
        let mut state = json!({});
        set_days(&mut state, 7, 1000);
        let end = expiry(&state);
        assert_eq!(remaining(end, 1000), 7);
        assert_eq!(remaining(end, 1000 + DAY), 6);
        assert_eq!(remaining(end, 1000 + 7 * DAY - 1), 1);
        assert_eq!(remaining(end, 1000 + 7 * DAY), 0);
        assert!(end.is_some());
        set_days(&mut state, 0, 1000);
        assert_eq!(expiry(&state), None);
    }
    #[test]
    fn editing_profile_does_not_extend_subscription() {
        let mut state = json!({});
        set_days(&mut state, 7, 1000);
        let before = expiry(&state);
        state["username"] = json!("New name");
        assert_eq!(expiry(&state), before);
    }
}
