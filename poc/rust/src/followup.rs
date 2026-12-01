//! 仮説2の追加の計測(bin/h2_followup)の集計に使う、判定の比較と時間の合計。

use serde_json::Value;
pub use std::collections::BTreeSet;

/// mutant 1件の結果を1語にする。killed なら内訳、survived なら "survived"、判定が無ければ reason。
pub fn outcome(v: &Value) -> String {
    match v["verdict"].as_str() {
        Some("survived") => "survived".into(),
        _ => v["reason"].as_str().unwrap_or("unknown").into(),
    }
}

fn id_of(v: &Value) -> u64 {
    v["id"].as_u64().expect("mutant の id")
}

/// killed / survived が違う mutant の (id, a の結果, b の結果)。a と b は同じ mutant の並び。
pub fn verdict_mismatches(a: &[Value], b: &[Value]) -> Vec<(u64, String, String)> {
    a.iter()
        .zip(b)
        .filter(|(x, y)| x["verdict"] != y["verdict"])
        .map(|(x, y)| (id_of(x), outcome(x), outcome(y)))
        .collect()
}

/// 結果(内訳を含む)が違う mutant の (id, a の結果, b の結果)。
pub fn outcome_changes(a: &[Value], b: &[Value]) -> Vec<(u64, String, String)> {
    a.iter()
        .zip(b)
        .filter(|(x, y)| outcome(x) != outcome(y))
        .map(|(x, y)| (id_of(x), outcome(x), outcome(y)))
        .collect()
}

/// mutant ごとの時間(wall_seconds)の合計。excluded の mutant は数えない。
pub fn wall_sum(verdicts: &[Value], excluded: &BTreeSet<u64>) -> f64 {
    verdicts
        .iter()
        .filter(|v| !excluded.contains(&id_of(v)))
        .map(|v| v["wall_seconds"].as_f64().unwrap_or(0.0))
        .sum()
}

/// タイムアウトになった mutant の id。
pub fn timeout_ids(verdicts: &[Value]) -> BTreeSet<u64> {
    verdicts.iter().filter(|v| v["reason"] == "timeout").map(id_of).collect()
}

pub fn median(xs: &[f64]) -> f64 {
    let mut s = xs.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).expect("NaN でない"));
    let n = s.len();
    if n % 2 == 1 { s[n / 2] } else { (s[n / 2 - 1] + s[n / 2]) / 2.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn outcome_is_reason_for_killed_and_survived_otherwise() {
        assert_eq!(outcome(&json!({"verdict": "killed", "reason": "timeout"})), "timeout");
        assert_eq!(outcome(&json!({"verdict": "survived", "reason": null})), "survived");
        assert_eq!(outcome(&json!({"verdict": null, "reason": "parent_stopped"})), "parent_stopped");
    }

    #[test]
    fn verdict_mismatches_lists_ids_whose_killed_or_survived_differ() {
        let a = vec![
            json!({"id": 1, "verdict": "killed", "reason": "test_failure"}),
            json!({"id": 2, "verdict": "killed", "reason": "timeout"}),
            json!({"id": 3, "verdict": "survived", "reason": null}),
        ];
        let b = vec![
            json!({"id": 1, "verdict": "survived", "reason": null}),
            json!({"id": 2, "verdict": "killed", "reason": "test_failure"}),
            json!({"id": 3, "verdict": "survived", "reason": null}),
        ];
        let d = verdict_mismatches(&a, &b);
        assert_eq!(d, vec![(1, "test_failure".to_string(), "survived".to_string())]);
    }

    #[test]
    fn outcome_changes_lists_ids_whose_reason_differs() {
        let a = vec![
            json!({"id": 1, "verdict": "killed", "reason": "test_failure"}),
            json!({"id": 2, "verdict": "survived", "reason": null}),
        ];
        let b = vec![
            json!({"id": 1, "verdict": "killed", "reason": "timeout"}),
            json!({"id": 2, "verdict": "survived", "reason": null}),
        ];
        assert_eq!(outcome_changes(&a, &b), vec![(1, "test_failure".to_string(), "timeout".to_string())]);
    }

    #[test]
    fn wall_sum_skips_excluded_ids() {
        let v = vec![
            json!({"id": 1, "wall_seconds": 0.5}),
            json!({"id": 2, "wall_seconds": 2.0}),
            json!({"id": 3, "wall_seconds": 0.25}),
        ];
        let ex: BTreeSet<u64> = [2].into_iter().collect();
        assert_eq!(wall_sum(&v, &ex), 0.75);
        assert_eq!(wall_sum(&v, &BTreeSet::new()), 2.75);
    }

    #[test]
    fn timeout_ids_collects_ids_with_reason_timeout() {
        let v = vec![
            json!({"id": 1, "verdict": "killed", "reason": "timeout"}),
            json!({"id": 2, "verdict": "killed", "reason": "test_failure"}),
        ];
        assert_eq!(timeout_ids(&v), [1].into_iter().collect::<BTreeSet<u64>>());
    }

    #[test]
    fn median_of_odd_and_even_lengths() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), 2.5);
    }
}
