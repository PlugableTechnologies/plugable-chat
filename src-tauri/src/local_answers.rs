//! Local calculations must be unambiguous. Leave prose, mixed units and unsupported
//! rounding conventions to the normal conversation path.
use regex::Regex;
use std::sync::LazyLock;

pub fn arithmetic(input: &str) -> Option<String> {
    static EXPR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?i)^(?:(?:calculate|compute|evaluate|what is|return only|give me)\s+)?(-?\d+(?:\.\d+)?)\s*(times|multiplied by|plus|minus|divided by|percent of|% of|[+*/×÷-])\s*(-?\d+(?:\.\d+)?)(?:\s+as digits)?[.?!]?(?:\s+(?:digits only|reply with only the number|just the number)\.?)?$"
    ).unwrap()
    });
    static DISCOUNT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?i)^(?:invoice amount|price|subtotal|total|cost|amount) (?:is|of) \$?(\d+(?:\.\d{1,2})?)(?: dollars| usd)?[.,] (?:give|calculate|compute|what is|find) (?:only )?(?:the )?(\d+(?:\.\d+)?)\s*(?:percent|%) discount(?: (?:amount|in dollars))?(?: as digits)?[.?!]?$"
    ).unwrap()
    });
    static PACKS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?i)^(?:an? (?:carton|box|crate|case) (?:has|contains) )?(\d+) (?:packs|boxes|sets|bags|groups) of (\d+)(?: items)?[.?] (?:how many items|total items)\?(?: digits only\.)?$"
    ).unwrap()
    });
    static STOCK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?i)^(?:stock|inventory) starts at (\d+), ships (\d+) and receives (\d+)\. (?:ending|final) (?:stock|inventory)\?(?: digits only\.)?$"
    ).unwrap()
    });
    let input = input.trim();
    if let Some(c) = PACKS.captures(input) {
        return Some(
            c[1].parse::<u128>()
                .ok()?
                .checked_mul(c[2].parse().ok()?)?
                .to_string(),
        );
    }
    if let Some(c) = STOCK.captures(input) {
        return Some(
            c[1].parse::<i128>()
                .ok()?
                .checked_sub(c[2].parse().ok()?)?
                .checked_add(c[3].parse().ok()?)?
                .to_string(),
        );
    }
    if let Some(c) = DISCOUNT.captures(input) {
        let pct = decimal(&c[2])?;
        if pct > 100 * SCALE {
            return None;
        }
        let value = divide(decimal(&c[1])?.checked_mul(pct)?, 100 * SCALE)?;
        return (value % (SCALE / 100) == 0).then(|| format_number(value));
    }
    let c = EXPR.captures(input)?;
    let (a, b) = (decimal(&c[1])?, decimal(&c[3])?);
    let result = match c[2].to_ascii_lowercase().as_str() {
        "+" | "plus" => a.checked_add(b)?,
        "-" | "minus" => a.checked_sub(b)?,
        "*" | "×" | "times" | "multiplied by" => divide(a.checked_mul(b)?, SCALE)?,
        "percent of" | "% of" => divide(a.checked_mul(b)?, 100 * SCALE)?,
        _ => divide(a.checked_mul(SCALE)?, b)?,
    };
    Some(format_number(result))
}

const SCALE: i128 = 1_000_000;
fn decimal(s: &str) -> Option<i128> {
    let (whole, frac) = s
        .trim_start_matches('-')
        .split_once('.')
        .unwrap_or((s.trim_start_matches('-'), ""));
    if frac.len() > 6 {
        return None;
    }
    let raw = format!("{whole}{frac:0<6}").parse::<i128>().ok()?;
    Some(if s.starts_with('-') { -raw } else { raw })
}
fn divide(a: i128, b: i128) -> Option<i128> {
    if a.checked_rem(b)? != 0 {
        return None;
    }
    a.checked_div(b)
}
fn format_number(n: i128) -> String {
    let sign = if n < 0 { "-" } else { "" };
    let x = n.unsigned_abs();
    format!("{sign}{}.{:06}", x / SCALE as u128, x % SCALE as u128)
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_amounts() {
        for (text, want) in [
            ("0.1 plus 0.2", "0.3"),
            ("12.5 percent of 72", "9"),
            ("Price is $50. Calculate the 15% discount.", "7.5"),
            ("-2.5 × 3", "-7.5"),
            ("42 / 8", "5.25"),
            ("7-7", "0"),
            ("A crate contains 23 bags of 18. Total items?", "414"),
            (
                "Inventory starts at 9, ships 6 and receives 15. Final stock?",
                "18",
            ),
        ] {
            assert_eq!(arithmetic(text).as_deref(), Some(want));
        }
    }
    #[test]
    fn declines_ambiguous_requests() {
        for text in [
            "1/3",
            "1/0",
            "Tell me about 4 times 6",
            "15% off plus tax",
            "2 * 3 + 4",
            "5 EUR plus 3 dollars",
            "Invoice amount is 1.05 dollars. Calculate the 5 percent discount.",
            "999999999999999999999999999999999999999999 * 4",
        ] {
            assert_eq!(arithmetic(text), None);
        }
    }
}

pub const MODEL: &str = "mlx-qwen3.5-4b";
