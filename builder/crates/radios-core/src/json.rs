use anyhow::{Result, anyhow, bail};
use serde_json::Value;

pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|v| v != 0.0).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

pub fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Array(a) => {
            let inner: Vec<String> = a.iter().map(py_repr).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Object(o) => {
            let inner: Vec<String> = o
                .iter()
                .map(|(k, v)| format!("{}: {}", py_repr(&Value::String(k.clone())), py_repr(v)))
                .collect();
            format!("{{{}}}", inner.join(", "))
        }
    }
}

pub fn py_repr(value: &Value) -> String {
    match value {
        Value::String(s) => {
            let quote = if !s.contains('\'') || s.contains('"') {
                '\''
            } else {
                '"'
            };
            let mut out = String::new();
            out.push(quote);
            for ch in s.chars() {
                match ch {
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if c == quote => {
                        out.push('\\');
                        out.push(c);
                    }
                    c => out.push(c),
                }
            }
            out.push(quote);
            out
        }
        _ => py_str(value),
    }
}

pub fn text(value: Option<&Value>, default: &str) -> String {
    match value {
        None | Some(Value::Null) => default.to_string(),
        Some(v) => py_str(v).trim().to_string(),
    }
}

pub fn parse_int_base0(raw: &str) -> Result<i64> {
    let s = raw.trim();
    if s.is_empty() {
        bail!("invalid literal for int() with base 0: {raw:?}");
    }
    let mut chars = s.chars();
    let first = chars.next().unwrap();
    let (negative, rest) = match first {
        '+' => (false, &s[1..]),
        '-' => (true, &s[1..]),
        _ => (false, s),
    };
    if rest.is_empty() {
        bail!("invalid literal for int() with base 0: {raw:?}");
    }
    let lower = rest.to_ascii_lowercase();
    let (radix, digits) = if let Some(d) = lower.strip_prefix("0x") {
        (16, d)
    } else if let Some(d) = lower.strip_prefix("0o") {
        (8, d)
    } else if let Some(d) = lower.strip_prefix("0b") {
        (2, d)
    } else {
        (10, lower.as_str())
    };
    if digits.is_empty() {
        bail!("invalid literal for int() with base 0: {raw:?}");
    }
    if radix == 10
        && digits.len() > 1
        && digits.starts_with('0')
        && digits.chars().any(|c| c != '0')
    {
        bail!("invalid literal for int() with base 0: {raw:?}");
    }
    let digits_len = lower.len() - (lower.len() - digits.len());
    let original_digits = &rest[rest.len() - digits_len..];
    let mut value: i128 = 0;
    for ch in original_digits.chars() {
        if ch == '_' {
            continue;
        }
        let Some(digit) = ch.to_digit(radix) else {
            bail!("invalid literal for int() with base 0: {raw:?}");
        };
        value = value
            .checked_mul(radix as i128)
            .and_then(|v| v.checked_add(digit as i128))
            .ok_or_else(|| anyhow!("integer literal out of range: {raw:?}"))?;
    }
    if negative {
        value = -value;
    }
    i64::try_from(value).map_err(|_| anyhow!("integer literal out of range: {raw:?}"))
}

pub fn float_value(value: &Value) -> Result<f64> {
    match value {
        Value::Number(n) => n
            .as_f64()
            .ok_or_else(|| anyhow!("could not convert number to float")),
        Value::String(s) => s
            .trim()
            .parse::<f64>()
            .map_err(|_| anyhow!("could not convert string to float: {:?}", s)),
        Value::Bool(true) => Ok(1.0),
        Value::Bool(false) => Ok(0.0),
        other => bail!("could not convert {} to float", py_str(other)),
    }
}

pub fn int_value(value: &Value) -> Result<i64> {
    match value {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i)
            } else if let Some(u) = n.as_u64() {
                i64::try_from(u).map_err(|_| anyhow!("integer out of range: {u}"))
            } else if let Some(f) = n.as_f64() {
                Ok(f.trunc() as i64)
            } else {
                bail!("could not convert number to int")
            }
        }
        Value::String(s) => s
            .trim()
            .parse::<i64>()
            .or_else(|_| s.trim().parse::<f64>().map(|f| f.trunc() as i64))
            .map_err(|_| anyhow!("invalid literal for int(): {:?}", s)),
        Value::Bool(true) => Ok(1),
        Value::Bool(false) => Ok(0),
        other => bail!("could not convert {} to int", py_str(other)),
    }
}

pub fn optional_int(value: Option<&Value>) -> Result<Option<i64>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.is_empty() => Ok(None),
        Some(Value::String(s)) => Ok(Some(parse_int_base0(s)?)),
        Some(v) => Ok(Some(int_value(v)?)),
    }
}

pub fn py_round(value: f64) -> f64 {
    value.round_ties_even()
}
