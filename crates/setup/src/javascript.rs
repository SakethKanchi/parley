use serde_json::Value;

pub fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => ryu_js::Buffer::new()
            .format(value.as_f64().unwrap())
            .to_owned(),
        Value::String(value) => value.clone(),
        Value::Array(values) => values
            .iter()
            .map(|value| {
                if value.is_null() {
                    String::new()
                } else {
                    js_string(value)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

pub fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|n| n != 0.0),
        Value::String(value) => !value.is_empty(),
        _ => true,
    }
}

pub fn js_trim(value: &str) -> &str {
    value.trim_matches(|c| {
        matches!(c, '\u{9}'..='\u{d}' | ' ' | '\u{a0}' | '\u{1680}'
        | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}'
        | '\u{3000}' | '\u{feff}')
    })
}

pub fn parse_number(input: &str) -> f64 {
    let input = js_trim(input);
    let radix = match input.as_bytes() {
        [b'0', b'x' | b'X', ..] => 16,
        [b'0', b'o' | b'O', ..] => 8,
        [b'0', b'b' | b'B', ..] => 2,
        _ => {
            return match input {
                "" => 0.0,
                "Infinity" | "+Infinity" => f64::INFINITY,
                "-Infinity" => f64::NEG_INFINITY,
                _ if input.bytes().all(|c| {
                    c.is_ascii_digit() || matches!(c, b'.' | b'+' | b'-' | b'e' | b'E')
                }) =>
                {
                    input.parse().unwrap_or(f64::NAN)
                }
                _ => f64::NAN,
            };
        }
    };
    let digits = &input[2..];
    if digits.is_empty() {
        return f64::NAN;
    }
    digits.chars().fold(0.0, |n, ch| {
        n * f64::from(radix) + ch.to_digit(radix).map_or(f64::NAN, f64::from)
    })
}
