//! Uso de los límites del plan, tal como lo da Claude Code.

use jiff::{Timestamp, tz::TimeZone};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Limit {
    /// De 0 a 100.
    pub percent: f32,
    pub resets_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Usage {
    pub five_hour: Option<Limit>,
    pub week: Option<Limit>,
}

/// Lee la respuesta a `get_usage`. No hay datos si se usa una clave de API en lugar de un plan.
///
/// Claude Code avisa de que este formato es experimental: lo que falte se omite.
pub fn parse(response: &Value) -> Option<Usage> {
    let limits = &response["rate_limits"];
    let usage = Usage { five_hour: limit(&limits["five_hour"]), week: limit(&limits["seven_day"]) };
    (usage.five_hour.is_some() || usage.week.is_some()).then_some(usage)
}

fn limit(value: &Value) -> Option<Limit> {
    Some(Limit {
        percent: value["utilization"].as_f64()?.clamp(0., 100.) as f32,
        resets_at: value["resets_at"].as_str().and_then(|date| date.parse().ok()),
    })
}

impl Limit {
    /// Hora local en la que se restablece, con el día si no es hoy: «19:00» o «mié 08:00».
    pub fn reset_label(&self) -> Option<String> {
        Some(reset_label(self.resets_at?, Timestamp::now(), TimeZone::system()))
    }
}

fn reset_label(resets_at: Timestamp, now: Timestamp, zone: TimeZone) -> String {
    const DAYS: [&str; 7] = ["lun", "mar", "mié", "jue", "vie", "sáb", "dom"];
    let reset = resets_at.to_zoned_datetime(zone.clone());
    let time = format!("{:02}:{:02}", reset.hour(), reset.minute());
    if reset.date() == now.to_zoned_datetime(zone).date() {
        time
    } else {
        format!("{} {time}", DAYS[reset.weekday().to_monday_zero_offset() as usize])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_both_limits() {
        let usage = parse(&json!({ "rate_limits": {
            "five_hour": { "utilization": 27, "resets_at": "2027-01-01T01:00:00+00:00" },
            "seven_day": { "utilization": 16.5, "resets_at": null },
        }}))
        .unwrap();
        let five_hour = usage.five_hour.unwrap();
        assert_eq!(five_hour.percent, 27.);
        assert_eq!(five_hour.resets_at, Some("2027-01-01T01:00:00Z".parse().unwrap()));
        assert_eq!(usage.week, Some(Limit { percent: 16.5, resets_at: None }));
    }

    #[test]
    fn has_no_usage_without_a_plan() {
        assert_eq!(parse(&json!({ "rate_limits_available": false, "rate_limits": null })), None);
    }

    #[test]
    fn labels_resets_in_local_time() {
        let zone = TimeZone::fixed(jiff::tz::offset(-6));
        let now = "2026-12-31T23:50:00Z".parse().unwrap();
        let label = |date: &str| reset_label(date.parse().unwrap(), now, zone.clone());
        // En UTC ya es el día siguiente, pero en hora local sigue siendo hoy.
        assert_eq!(label("2027-01-01T01:00:00Z"), "19:00");
        assert_eq!(label("2027-01-06T14:00:00Z"), "mié 08:00");
    }
}
