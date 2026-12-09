use std::time::Duration;

#[derive(Debug, Clone)]
pub struct NetworkEndpoint {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub allow_insecure_remote_http: bool,
}

#[derive(Debug, Clone)]
pub struct NetworkEndpointValidation {
    pub valid: bool,
    pub encrypted: bool,
    pub loopback: bool,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct ReconnectPolicy {
    pub initial_delay: Duration,
    pub maximum_delay: Duration,
    pub multiplier: f64,
    pub jitter_fraction: f64,
    pub maximum_attempts: u32,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            initial_delay: Duration::from_millis(500),
            maximum_delay: Duration::from_secs(30),
            multiplier: 2.0,
            jitter_fraction: 0.2,
            maximum_attempts: 10,
        }
    }
}

pub fn validate_network_endpoint(endpoint: &NetworkEndpoint) -> NetworkEndpointValidation {
    let scheme = endpoint.scheme.to_ascii_lowercase();
    let encrypted = scheme == "https";
    let loopback = is_loopback_host(&endpoint.host);
    let mut result = NetworkEndpointValidation {
        valid: false,
        encrypted,
        loopback,
        message: String::new(),
    };
    if scheme != "http" && scheme != "https" {
        result.message = "only HTTP or HTTPS device endpoints are supported".to_owned();
        return result;
    }
    if endpoint.host.is_empty()
        || endpoint.host.chars().any(|character| {
            character.is_whitespace() || matches!(character, '/' | '@' | '?' | '#')
        })
    {
        result.message =
            "device host must be a host name or IP address without credentials or a path"
                .to_owned();
        return result;
    }
    if endpoint.port == 0 {
        result.message = "device endpoint port must be between 1 and 65535".to_owned();
        return result;
    }
    if scheme == "http" && !loopback && !endpoint.allow_insecure_remote_http {
        result.message = "remote unencrypted HTTP requires explicit operator approval".to_owned();
        return result;
    }
    result.valid = true;
    result.message = if encrypted {
        "encrypted network endpoint".to_owned()
    } else if loopback {
        "unencrypted loopback endpoint".to_owned()
    } else {
        "unencrypted remote endpoint explicitly approved".to_owned()
    };
    result
}

pub fn reconnect_delay(
    policy: &ReconnectPolicy,
    attempt: u32,
    jitter_unit: f64,
) -> Result<Duration, NetworkPolicyError> {
    if policy.initial_delay.is_zero()
        || policy.maximum_delay < policy.initial_delay
        || policy.multiplier < 1.0
        || !(0.0..=1.0).contains(&policy.jitter_fraction)
        || !policy.multiplier.is_finite()
        || !policy.jitter_fraction.is_finite()
    {
        return Err(NetworkPolicyError::InvalidReconnectPolicy);
    }
    let capped_attempt = attempt.min(63);
    let scaled = policy.initial_delay.as_secs_f64() * policy.multiplier.powi(capped_attempt as i32);
    let capped = scaled.min(policy.maximum_delay.as_secs_f64());
    let unit = jitter_unit.clamp(0.0, 1.0);
    let jitter = 1.0 + (unit - 0.5) * 2.0 * policy.jitter_fraction;
    let milliseconds = (capped * jitter * 1000.0)
        .round()
        .clamp(1.0, policy.maximum_delay.as_secs_f64() * 1000.0) as u64;
    Ok(Duration::from_millis(milliseconds))
}

pub fn should_retry_network_failure(
    policy: &ReconnectPolicy,
    attempt: u32,
    http_status_code: u16,
    transport_failure: bool,
) -> bool {
    if attempt >= policy.maximum_attempts {
        return false;
    }
    if transport_failure {
        return true;
    }
    matches!(http_status_code, 408 | 425 | 429) || http_status_code >= 500
}

fn is_loopback_host(host: &str) -> bool {
    let folded = host.to_ascii_lowercase();
    if matches!(folded.as_str(), "localhost" | "::1" | "[::1]") {
        return true;
    }
    folded.starts_with("127.")
        && folded
            .chars()
            .all(|character| character.is_ascii_digit() || character == '.')
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum NetworkPolicyError {
    #[error("invalid reconnect policy")]
    InvalidReconnectPolicy,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_secure_loopback_and_remote_http_policy() {
        let secure = validate_network_endpoint(&NetworkEndpoint {
            scheme: "https".to_owned(),
            host: "observatory.local".to_owned(),
            port: 443,
            allow_insecure_remote_http: false,
        });
        assert!(secure.valid && secure.encrypted && !secure.loopback);
        let local = validate_network_endpoint(&NetworkEndpoint {
            scheme: "http".to_owned(),
            host: "127.0.0.1".to_owned(),
            port: 11111,
            allow_insecure_remote_http: false,
        });
        assert!(local.valid && local.loopback && !local.encrypted);
        let remote = validate_network_endpoint(&NetworkEndpoint {
            scheme: "http".to_owned(),
            host: "192.168.1.20".to_owned(),
            port: 11111,
            allow_insecure_remote_http: false,
        });
        assert!(!remote.valid);
    }

    #[test]
    fn computes_bounded_reconnect_delay() {
        let policy = ReconnectPolicy::default();
        assert_eq!(
            reconnect_delay(&policy, 0, 0.5).unwrap(),
            Duration::from_millis(500)
        );
        assert_eq!(
            reconnect_delay(&policy, 3, 0.5).unwrap(),
            Duration::from_secs(4)
        );
        assert_eq!(
            reconnect_delay(&policy, 20, 0.5).unwrap(),
            Duration::from_secs(30)
        );
    }

    #[test]
    fn classifies_retryable_failures() {
        let policy = ReconnectPolicy::default();
        assert!(should_retry_network_failure(&policy, 0, 503, false));
        assert!(!should_retry_network_failure(&policy, 0, 401, false));
        assert!(!should_retry_network_failure(
            &policy,
            policy.maximum_attempts,
            503,
            true
        ));
    }
}
