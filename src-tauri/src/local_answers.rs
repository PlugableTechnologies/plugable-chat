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

pub fn render_rows(raw: &str) -> Option<String> {
    let result: serde_json::Value = serde_json::from_str(raw).ok()?;
    let columns = result["columns"].as_array()?;
    let rows = result["rows"].as_array()?;
    if columns.is_empty()
        || rows.is_empty()
        || rows.len() > 20
        || result["success"] != true
        || !result["error"].is_null()
        || result["row_count"].as_u64()? != rows.len() as u64
    {
        return None;
    }
    let mut text = String::new();
    for row in rows {
        let cells = row.as_array()?;
        if cells.len() != columns.len() {
            return None;
        }
        let mut fields = Vec::new();
        for (c, v) in columns.iter().zip(cells) {
            let value = match v {
                serde_json::Value::String(s) => s.clone(),
                _ => v.to_string(),
            };
            let label = c.as_str()?;
            if label.is_empty()
                || label.contains(['<', '>', '\n', '\r', '[', ']'])
                || value.contains(['<', '>', '\n', '\r', '[', ']'])
            {
                return None;
            }
            fields.push(format!("{}: {}", label, value));
        }
        text.push_str(&fields.join(" · "));
        text.push('\n');
    }
    (text.len() <= 4000).then(|| text.trim_end().to_string())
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
    #[test]
    fn result_needs_matching_cells() {
        assert_eq!(
            render_rows(
                r#"{"success":true,"row_count":1,"columns":["area","count"],"rows":[["West",31]]}"#
            )
            .unwrap(),
            "area: West · count: 31"
        );
        assert!(render_rows(r#"{"columns":["area"],"rows":[["West",31]]}"#).is_none());
    }
}

pub const MODEL: &str = "mlx-qwen3.5-4b";

pub fn is_demo(source: &str, table: &str) -> bool {
    source == crate::demo_schema::EMBEDDED_DEMO_SOURCE_ID
        && table == crate::demo_schema::CHICAGO_CRIMES_TABLE_FQ_NAME
}

pub fn aggregate_request(question: &str) -> bool {
    static AGG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(how many|count|total|most|least|fewest|top|average|sum|group by)\b")
            .unwrap()
    });
    AGG.is_match(question)
}

pub fn clean_query(text: &str) -> &str {
    let s = text.trim();
    s.strip_prefix("```sql")
        .or_else(|| s.strip_prefix("```"))
        .unwrap_or(s)
        .trim_end_matches("```")
        .trim()
}

pub fn query_messages(question: &str) -> Vec<crate::protocol::ChatMessage> {
    // This vocabulary belongs to the bundled dataset only. Never enumerate customer columns without consent.
    let categories="ARSON, ASSAULT, BATTERY, BURGLARY, CONCEALED CARRY LICENSE VIOLATION, CRIMINAL DAMAGE, CRIMINAL SEXUAL ASSAULT, CRIMINAL TRESPASS, DECEPTIVE PRACTICE, GAMBLING, HOMICIDE, HUMAN TRAFFICKING, INTERFERENCE WITH PUBLIC OFFICER, INTIMIDATION, KIDNAPPING, LIQUOR LAW VIOLATION, MOTOR VEHICLE THEFT, NARCOTICS, NON-CRIMINAL, OBSCENITY, OFFENSE INVOLVING CHILDREN, OTHER NARCOTIC VIOLATION, OTHER OFFENSE, PROSTITUTION, PUBLIC INDECENCY, PUBLIC PEACE VIOLATION, ROBBERY, SEX OFFENSE, STALKING, THEFT, WEAPONS VIOLATION";
    let schema = crate::demo_schema::CHICAGO_CRIMES_CREATE_TABLE;
    let prompt=format!("Return only a single read-only SQLite SELECT for this question. Use this schema: {schema}\nAllowed primary_type values: {categories}. For counts, use COUNT(*) with a WHERE filter for the requested category. Match the exact stored spelling of each category. Boolean fields use 1 for true, 0 for false. For a community area report its name. Use the dedicated gun field for gun involvement. Include counts in grouped results. Output raw SQL only.");
    [("system", prompt), ("user", question.to_string())]
        .into_iter()
        .map(|(role, content)| crate::protocol::ChatMessage {
            role: role.to_string(),
            content,
            system_prompt: None,
            tool_calls: None,
            tool_call_id: None,
        })
        .collect()
}
