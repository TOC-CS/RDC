use std::time::Duration;

const MAX_ATTEMPTS: usize = 5;
const BACKOFF_MS: [u64; 4] = [250, 500, 1000, 2000];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Expected<'a> {
    pub device: &'a str,
    pub package: &'a str,
    pub version: &'a str,
    pub build: &'a str,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Observation {
    pub device: String,
    pub package: String,
    pub version: String,
    pub build: String,
    pub connected: bool,
}

pub fn verify(
    expected: &Expected<'_>,
    mut observe: impl FnMut() -> Result<Option<Observation>, &'static str>,
    mut wait: impl FnMut(std::time::Duration),
) -> Result<usize, &'static str> {
    if expected.device.is_empty()
        || expected.package.is_empty()
        || expected.version.is_empty()
        || expected.build.is_empty()
    {
        return Err("invalid target");
    }

    for attempt in 1..=MAX_ATTEMPTS {
        let observed = match observe() {
            Ok(observed) => observed,
            Err(_) => return Err("observation failed"),
        };

        if let Some(observed) = observed {
            if observed.device.is_empty() || observed.package.is_empty() {
                return Err("invalid target");
            }
            if observed.device.as_str() != expected.device
                || observed.package.as_str() != expected.package
            {
                return Err("target mismatch");
            }
            if observed.connected
                && observed.version.as_str() == expected.version
                && observed.build.as_str() == expected.build
            {
                return Ok(attempt);
            }
        }

        if attempt < MAX_ATTEMPTS {
            wait(Duration::from_millis(BACKOFF_MS[attempt - 1]));
        }
    }

    Err("verification timed out")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expected() -> Expected<'static> {
        Expected {
            device: "dev",
            package: "pkg",
            version: "2.0",
            build: "42",
        }
    }

    fn seen(version: &str, build: &str, connected: bool) -> Observation {
        Observation {
            device: "dev".to_owned(),
            package: "pkg".to_owned(),
            version: version.to_owned(),
            build: build.to_owned(),
            connected,
        }
    }

    #[test]
    fn success_is_immediate_and_observed_once() {
        let expected = expected();
        let mut observations = 0;
        let mut waits = 0;

        let result = verify(
            &expected,
            || {
                observations += 1;
                Ok(Some(seen("2.0", "42", true)))
            },
            |_| waits += 1,
        );

        assert_eq!(result, Ok(1));
        assert_eq!((observations, waits), (1, 0));
    }

    #[test]
    fn unavailable_is_bounded_with_exact_backoff() {
        let expected = expected();
        let mut observations = 0;
        let mut waits = Vec::new();

        let result = verify(
            &expected,
            || {
                observations += 1;
                Ok(None)
            },
            |delay| waits.push(delay),
        );

        assert!(result.is_err());
        assert_eq!(observations, MAX_ATTEMPTS);
        assert_eq!(
            waits,
            vec![
                Duration::from_millis(250),
                Duration::from_millis(500),
                Duration::from_millis(1000),
                Duration::from_millis(2000),
            ]
        );
    }

    #[test]
    fn fifth_attempt_can_succeed_without_an_extra_wait() {
        let expected = expected();
        let mut observations = 0;
        let mut waits = 0;

        let result = verify(
            &expected,
            || {
                observations += 1;
                if observations == 5 {
                    Ok(Some(seen("2.0", "42", true)))
                } else {
                    Ok(None)
                }
            },
            |_| waits += 1,
        );

        assert_eq!(result, Ok(5));
        assert_eq!((observations, waits), (5, 4));
    }

    #[test]
    fn outdated_and_disconnected_observations_are_retried() {
        let expected = expected();
        let mut observations = 0;
        let mut waits = Vec::new();

        let result = verify(
            &expected,
            || {
                observations += 1;
                Ok(Some(match observations {
                    1 => seen("1.0", "42", true),
                    2 => seen("2.0", "41", true),
                    3 => seen("2.0", "42", false),
                    _ => seen("2.0", "42", true),
                }))
            },
            |delay| waits.push(delay),
        );

        assert_eq!(result, Ok(4));
        assert_eq!(observations, 4);
        assert_eq!(
            waits,
            vec![
                Duration::from_millis(250),
                Duration::from_millis(500),
                Duration::from_millis(1000),
            ]
        );
    }

    #[test]
    fn invalid_expected_target_never_calls_callbacks() {
        for expected in [
            Expected {
                device: "",
                package: "pkg",
                version: "2.0",
                build: "42",
            },
            Expected {
                device: "dev",
                package: "",
                version: "2.0",
                build: "42",
            },
        ] {
            let mut observations = 0;
            let mut waits = 0;

            let result = verify(
                &expected,
                || {
                    observations += 1;
                    Ok(None)
                },
                |_| waits += 1,
            );

            assert!(result.is_err());
            assert_eq!((observations, waits), (0, 0));
        }
    }

    #[test]
    fn mismatch_and_callback_error_fail_immediately() {
        let expected = expected();

        for (device, package) in [("other", "pkg"), ("dev", "other")] {
            let mut observations = 0;
            let mut waits = 0;

            let result = verify(
                &expected,
                || {
                    observations += 1;
                    Ok(Some(Observation {
                        device: device.to_owned(),
                        package: package.to_owned(),
                        version: "2.0".to_owned(),
                        build: "42".to_owned(),
                        connected: true,
                    }))
                },
                |_| waits += 1,
            );

            assert!(result.is_err());
            assert_eq!((observations, waits), (1, 0));
        }

        let mut observations = 0;
        let result = verify(
            &expected,
            || {
                observations += 1;
                Err("secret target id")
            },
            |_| panic!("unexpected wait"),
        );

        assert_eq!(observations, 1);
        assert!(!result.unwrap_err().contains("secret"));
    }
}
