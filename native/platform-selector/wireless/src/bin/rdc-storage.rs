use std::{env, process};

const MAX: u64 = (1 << 53) - 1;

fn parse(s: &str) -> Result<Option<u64>, ()> {
    if s == "?" {
        return Ok(None);
    }
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    match s.parse::<u64>() {
        Ok(n) if n <= MAX => Ok(Some(n)),
        _ => Err(()),
    }
}

fn run(args: &[&str]) -> Result<String, ()> {
    if args.len() != 3 {
        return Err(());
    }
    let total = parse(args[0])?;
    let data = parse(args[1])?;
    let free = parse(args[2])?;

    if total == Some(0) || data == Some(0) {
        return Err(());
    }
    if total.is_none() && data.is_none() && free.is_none() {
        return Err(());
    }
    if let (Some(t), Some(d)) = (total, data) {
        if d > t {
            return Err(());
        }
    }
    if let Some(f) = free {
        if total.is_some_and(|t| f > t) || data.is_some_and(|d| f > d) {
            return Err(());
        }
    }

    let used = match (data, free) {
        (Some(d), Some(f)) => Some(d - f),
        _ => None,
    };
    let mut fields = Vec::new();
    if let Some(n) = total {
        fields.push(format!("\"total_bytes\":{n}"));
    }
    if let Some(n) = data {
        fields.push(format!("\"data_capacity_bytes\":{n}"));
    }
    if let Some(n) = free {
        fields.push(format!("\"free_bytes\":{n}"));
    }
    if let Some(n) = used {
        fields.push(format!("\"data_used_bytes\":{n}"));
    }
    Ok(format!("{{{}}}", fields.join(",")))
}

fn main() {
    let args: Vec<String> = env::args_os()
        .skip(1)
        .map(|s| s.into_string().unwrap_or_else(|_| process::exit(2)))
        .collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&args) {
        Ok(json) => println!("{json}"),
        Err(()) => process::exit(2),
    }
}

#[cfg(test)]
mod tests {
    use super::run;

    #[test]
    fn complete() {
        assert_eq!(
            run(&["1000", "800", "300"]).unwrap(),
            r#"{"total_bytes":1000,"data_capacity_bytes":800,"free_bytes":300,"data_used_bytes":500}"#
        );
    }

    #[test]
    fn partial() {
        assert_eq!(
            run(&["1000", "?", "400"]).unwrap(),
            r#"{"total_bytes":1000,"free_bytes":400}"#
        );
    }

    #[test]
    fn zero_free() {
        assert_eq!(
            run(&["?", "800", "0"]).unwrap(),
            r#"{"data_capacity_bytes":800,"free_bytes":0,"data_used_bytes":800}"#
        );
    }

    #[test]
    fn invalid() {
        assert!(run(&["100", "200", "0"]).is_err());
    }
}
