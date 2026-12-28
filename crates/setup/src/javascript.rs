pub use store::javascript::{js_string, js_trim, js_truthy};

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
