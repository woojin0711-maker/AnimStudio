//! Limit JSON tool data after redaction and UI summarization. PNGs use the image budget.
use serde_json::{json, Value};

const HTTP: usize = 64 * 1024;
const CLI: usize = 512 * 1024;

pub fn limit(cli: bool) -> usize {
    if cli {
        CLI
    } else {
        HTTP
    }
}

fn priority(key: &str) -> u8 {
    match key {
        "passed" | "status" | "can_export" | "code" | "severity" | "check" | "clip" => 0,
        "issues" | "problems" | "failed" | "checks" | "clips" | "metrics" | "bones" | "message"
        | "detail" | "reason" | "times" => 1,
        _ => 2,
    }
}

// Budget in serialized UTF-8 bytes, including escaped characters and separators.
// Share space among siblings so one long description cannot hide all other findings.
fn fit(v: Value, budget: usize) -> Value {
    if v.to_string().len() <= budget {
        return v;
    }
    let mut left = budget.saturating_sub(2);
    match v {
        Value::Object(o) => {
            let mut entries: Vec<_> = o.into_iter().collect();
            entries.sort_by_key(|(k, _)| priority(k));
            let mut out = serde_json::Map::new();
            let mut remaining = entries.len();
            for (k, mut item) in entries {
                let key = json!(k).to_string().len() + 2;
                if left < key + 16 {
                    continue;
                }
                left -= key;
                let share = (left / remaining).max(256).min(left);
                // Keep failures ahead of routine successes in oversized reports.
                // Time series and numeric arrays must keep their original order.
                if matches!(k.as_str(), "clips" | "checks") && item.to_string().len() > share {
                    if let Some(rows) = item.as_array_mut() {
                        rows.sort_by_key(|row| row["status"] == "passed" || row["passed"] == true);
                    }
                }
                let part = fit(item, share);
                left -= part.to_string().len();
                out.insert(k, part);
                remaining -= 1;
            }
            Value::Object(out)
        }
        Value::Array(items) => {
            let mut out = Vec::new();
            let mut remaining = items.len();
            for item in items {
                if left < 17 {
                    break;
                }
                let share = (left / remaining).max(2048).min(left - 1);
                let part = fit(item, share);
                left -= part.to_string().len() + 1;
                remaining -= 1;
                out.push(part);
            }
            Value::Array(out)
        }
        Value::String(mut s) => {
            let mut end = left.saturating_sub(3).min(s.len());
            loop {
                while !s.is_char_boundary(end) {
                    end -= 1;
                }
                s.truncate(end);
                s.push('…');
                if json!(s).to_string().len() <= budget {
                    return Value::String(s);
                }
                end /= 2;
            }
        }
        _ => Value::Null,
    }
}

pub fn bounded(v: Value, budget: usize) -> Value {
    if v.to_string().len() <= budget {
        return v;
    }
    let mut out = fit(v, budget - 32);
    if out.is_object() {
        out["truncated"] = json!(true);
    } else {
        out = json!({"truncated":true, "data":out});
    }
    debug_assert!(out.to_string().len() <= budget);
    out
}

#[test]
fn validate_motion_limits_keep_structured_diagnostics() {
    for size in [10, 30, 40, 100, 600] {
        let report = json!({"status":"blocked","passed":false,"issues":[{"message":"무릎 역꺾임"}],
            "problems":["foot"],"metrics":{"count":5},"clips":[{"failed":["grip"]}],
            "bones":{"root":[0,1,2]},"checks":[{"status":"failed"}],
            "a": "x".repeat(size*1024)});
        for budget in [HTTP, CLI] {
            let out = bounded(report.clone(), budget);
            if size * 1024 < budget {
                assert_eq!(out, report);
            } else {
                assert_eq!(out["truncated"], true);
                assert!(out.to_string().len() <= budget);
                for key in [
                    "status", "passed", "issues", "problems", "metrics", "clips", "bones", "checks",
                ] {
                    assert_eq!(out[key], report[key]);
                }
            }
        }
    }
    let mut checks = vec![json!({"status":"passed","details":"x".repeat(1000)}); 200];
    checks.push(json!({"status":"failed","problems":["late failure"]}));
    let out = bounded(json!({"checks":checks}), HTTP);
    assert_eq!(out["checks"][0]["problems"][0], "late failure");
    let report =
        json!({"issues": vec![json!({"message":"한글\n".repeat(1024)}); 100], "problems":["foot"]});
    let out = bounded(report, HTTP);
    assert!(
        out.to_string().len() <= HTTP
            && out["issues"][0]["message"]
                .as_str()
                .unwrap()
                .contains("한글")
    );
    assert_eq!(out["problems"][0], "foot");
}
