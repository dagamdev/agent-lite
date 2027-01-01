//! Fechas relativas: «Hace 6 minutos».

pub use jiff::Timestamp;

pub fn ago(time: Timestamp) -> String {
    since(time, Timestamp::now())
}

fn since(time: Timestamp, now: Timestamp) -> String {
    let minutes = now.duration_since(time).as_secs() / 60;
    let plural =
        |count: i64, one: &str, many: &str| format!("Hace {count} {}", if count == 1 { one } else { many });
    match minutes {
        ..1 => "Ahora mismo".into(),
        1..60 => plural(minutes, "minuto", "minutos"),
        60..1440 => plural(minutes / 60, "hora", "horas"),
        1440..43200 => plural(minutes / 1440, "día", "días"),
        43200..525600 => plural(minutes / 43200, "mes", "meses"),
        _ => plural(minutes / 525600, "año", "años"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_down_to_the_largest_unit() {
        let now: Timestamp = "2026-12-31T12:00:00Z".parse().unwrap();
        let label = |time: &str| since(time.parse().unwrap(), now);
        assert_eq!(label("2026-12-31T11:59:30Z"), "Ahora mismo");
        assert_eq!(label("2026-12-31T12:05:00Z"), "Ahora mismo");
        assert_eq!(label("2026-12-31T11:59:00Z"), "Hace 1 minuto");
        assert_eq!(label("2026-12-31T09:10:00Z"), "Hace 2 horas");
        assert_eq!(label("2026-12-28T12:00:00Z"), "Hace 3 días");
        assert_eq!(label("2025-10-01T12:00:00Z"), "Hace 1 año");
    }
}
