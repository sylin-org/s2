//! Operator inputs shared by admission, fixtures and native control ports.
use crate::S2Error;

#[derive(Debug)]
pub struct HostName(String);

impl HostName {
    pub fn parse(args: &[String]) -> Result<Self, S2Error> {
        let invalid = |message: String| S2Error::Query {
            domain: "system.host.name".into(),
            message,
            hint: "Provide one RFC-1123 label such as node-01.".into(),
        };
        let [name] = args else {
            return Err(invalid("Expected one hostname".into()));
        };
        s2_spec::validate_hostname(name).map(Self).map_err(invalid)
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

pub fn volume(ns: &str, raw: &str) -> Result<f64, S2Error> {
    let value = raw.trim();
    let (number, scale) = value
        .strip_suffix('%')
        .map_or((value, 1.0), |pct| (pct.trim(), 100.0));
    let Some(level) = number
        .parse::<f64>()
        .ok()
        .filter(|v| (0.0..=scale).contains(v))
    else {
        return Err(S2Error::Query {
            domain: ns.into(),
            message: format!("Invalid volume {raw}"),
            hint: "Use a ratio from 0 to 1 or a percentage from 0% to 100%.".into(),
        });
    };
    Ok(level / scale)
}

pub fn mute(ns: &str, raw: &str, current: bool) -> Result<bool, S2Error> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "on" | "yes" => Ok(true),
        "false" | "0" | "off" | "no" => Ok(false),
        "toggle" => Ok(!current),
        _ => Err(S2Error::Query {
            domain: ns.into(),
            message: format!("Invalid mute state {raw}"),
            hint: "Use true, false or toggle.".into(),
        }),
    }
}

pub fn mute_observed(ns: &str, raw: &str, current: Option<bool>) -> Result<bool, S2Error> {
    if current.is_none() && raw.trim().eq_ignore_ascii_case("toggle") {
        return Err(S2Error::Adapter(
            "Cannot toggle without the current mute state".into(),
        ));
    }
    mute(ns, raw, current.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_rounding_follows_shared_validation() {
        assert_eq!(
            volume("volume", "12.5%").unwrap(),
            volume("volume", "0.125").unwrap()
        );
        for raw in ["NaN", "inf", "-1%", "101%", "1.01", ""] {
            assert!(volume("volume", raw).is_err());
        }
        assert!(mute_observed("mute", "toggle", None).is_err());
        assert!(mute_observed("mute", "true", None).unwrap());
        for current in [true, false] {
            assert_eq!(mute("mute", "toggle", current).unwrap(), !current);
        }
        for raw in ["mute", "unmute", "other"] {
            assert!(mute("mute", raw, false).is_err());
        }
    }
}
