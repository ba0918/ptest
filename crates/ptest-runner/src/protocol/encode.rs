//! 本体からワーカーへの指示を wire の値に変換する。
use super::{CasesRequest, Command, TestRequest, seed_text};
use crate::wire::Value;
use std::path::Path;
use std::sync::Arc;

fn path_value(path: &Path) -> Value {
    Value::str(path.as_os_str().as_encoded_bytes())
}

fn processes_value(settings: &crate::share::ProcessSettings) -> Value {
    let mut entries = vec![(
        "names",
        Value::list(settings.names.iter().map(Value::str).collect()),
    )];
    if let Some(instrumented) = &settings.instrumented {
        entries.extend([
            ("run", Value::str(&instrumented.run)),
            (
                "token",
                instrumented.token.as_ref().map_or(Value::Null, Value::str),
            ),
            ("host", path_value(&instrumented.host)),
            (
                "shares",
                Value::map(
                    instrumented
                        .shares
                        .iter()
                        .map(|(name, path)| (name.as_str(), path_value(path)))
                        .collect(),
                ),
            ),
            (
                "extension",
                instrumented
                    .extension
                    .as_ref()
                    .map_or(Value::Null, |e| Value::str(e.as_encoded_bytes())),
            ),
            (
                "identifiers",
                Value::map(
                    instrumented
                        .identifiers
                        .iter()
                        .map(|(name, identifier)| (name.as_str(), Value::str(identifier)))
                        .collect(),
                ),
            ),
            ("version", Value::str(&instrumented.version)),
            (
                "wait_ms",
                Value::Int(i64::try_from(instrumented.record_wait.as_millis()).unwrap_or(i64::MAX)),
            ),
        ]);
    }
    Value::map(entries)
}

impl Command {
    pub fn to_value(&self) -> Value {
        match self {
            Command::Init {
                bootstrap,
                fail_on_warning,
                fail_fast,
                isolated,
                coverage,
                operators,
                processes,
            } => Value::map(vec![
                ("type", Value::str("init")),
                (
                    "bootstrap",
                    bootstrap.as_deref().map_or(Value::Null, path_value),
                ),
                ("fail_on_warning", Value::Bool(*fail_on_warning)),
                ("fail_fast", Value::Bool(*fail_fast)),
                ("isolated", Value::Bool(*isolated)),
                (
                    "coverage",
                    coverage.map_or(Value::Null, |records| Value::Int(i64::from(records))),
                ),
                ("operators", Value::Bool(*operators)),
                ("processes", processes_value(processes)),
            ]),
            Command::Load(file) => Value::map(vec![
                ("type", Value::str("load")),
                ("file", path_value(file)),
            ]),
            Command::Run(request) | Command::Fuzz(request) => {
                let mut entries = vec![("type", Value::str("run"))];
                if matches!(self, Command::Fuzz(_)) {
                    entries.push(("fuzz", Value::Bool(true)));
                }
                entries.extend(request_entries(request, None));
                Value::map(entries)
            }
            Command::Input { remaining, choices } => Value::map(vec![
                (
                    "remaining",
                    Value::Int(i64::try_from(remaining.as_nanos()).unwrap_or(i64::MAX)),
                ),
                (
                    "choices",
                    choices.as_ref().map_or(Value::Null, |input| {
                        Value::list(input.iter().copied().map(Value::Int).collect())
                    }),
                ),
            ]),
            Command::Collect => Value::map(vec![("type", Value::str("collect"))]),
            Command::LoadHits => Value::map(vec![("type", Value::str("load_hits"))]),
            Command::OutsideHits => Value::map(vec![("type", Value::str("outside_hits"))]),
            Command::Sockets => Value::map(vec![("type", Value::str("sockets"))]),
            Command::Fork {
                token,
                mutant,
                child,
            } => Value::map(vec![
                ("type", Value::str("fork")),
                ("token", Value::str(token)),
                (
                    "mutant",
                    Value::Int(i64::try_from(*mutant).unwrap_or(i64::MAX)),
                ),
                (
                    "tests",
                    Value::list(
                        child
                            .requests
                            .iter()
                            .enumerate()
                            .map(|(i, r)| {
                                let mut entries = request_entries(r, child.requests[..i].last());
                                let limit = child.limits.get(i).copied().unwrap_or(0);
                                entries.push((
                                    "limit",
                                    Value::Int(i64::try_from(limit).unwrap_or(i64::MAX)),
                                ));
                                Value::map(entries)
                            })
                            .collect(),
                    ),
                ),
                ("isolated", Value::Bool(child.isolated)),
                ("record", Value::Bool(child.record)),
            ]),
            Command::Reap => Value::map(vec![("type", Value::str("reap"))]),
            Command::Quit => Value::map(vec![("type", Value::str("quit"))]),
        }
    }
}

/// テスト関数1つを表す項目(`run` の指示と、`fork` の指示の `tests` の要素)。
fn request_entries(
    request: &TestRequest,
    previous: Option<&TestRequest>,
) -> Vec<(&'static str, Value)> {
    let mut entries = vec![
        ("function", Value::str(&request.function)),
        (
            "before_each",
            Value::list(request.before_each.iter().map(Value::str).collect()),
        ),
        (
            "throws",
            request.throws.as_ref().map_or(Value::Null, Value::str),
        ),
        (
            "cases",
            cases_value(&request.cases, previous.map(|r| &r.cases)),
        ),
    ];
    if let Some(property) = &request.property {
        entries.push((
            "property",
            Value::map(vec![
                ("seed", Value::str(seed_text(property.seed))),
                (
                    "runs",
                    Value::Int(i64::try_from(property.runs).unwrap_or(i64::MAX)),
                ),
                ("shrink", Value::Bool(property.shrink)),
                (
                    "executions",
                    property.executions.map_or(Value::Null, |n| {
                        Value::Int(i64::try_from(n).unwrap_or(i64::MAX))
                    }),
                ),
                (
                    "timeout_ms",
                    Value::Int(i64::try_from(property.timeout.as_millis()).unwrap_or(i64::MAX)),
                ),
            ]),
        ));
    }
    entries
}

fn positions(items: &[usize]) -> Value {
    Value::list(
        items
            .iter()
            .map(|&i| Value::Int(i64::try_from(i).unwrap_or(i64::MAX)))
            .collect(),
    )
}

// 同じ組の一覧を使う指示が続く間は、子が直前の一覧を使い回す。
fn cases_value(cases: &CasesRequest, previous: Option<&CasesRequest>) -> Value {
    match cases {
        CasesRequest::None => Value::map(vec![("kind", Value::str("none"))]),
        CasesRequest::Listed { labels, selected } => Value::map(vec![
            ("kind", Value::str("listed")),
            (
                "labels",
                if matches!(previous, Some(CasesRequest::Listed {labels: prior, ..}) if Arc::ptr_eq(labels, prior))
                {
                    Value::Null
                } else {
                    Value::list(labels.iter().map(Value::str).collect())
                },
            ),
            ("selected", positions(selected)),
        ]),
        CasesRequest::From(function) => Value::map(vec![
            ("kind", Value::str("from")),
            ("function", Value::str(function)),
        ]),
        CasesRequest::Again {
            function,
            labels,
            remaining,
        } => Value::map(vec![
            ("kind", Value::str("again")),
            ("function", Value::str(function)),
            (
                "labels",
                Value::list(labels.iter().map(Value::str).collect()),
            ),
            ("remaining", positions(remaining)),
        ]),
        CasesRequest::Pick {
            function,
            labels,
            case,
        } => Value::map(vec![
            ("kind", Value::str("pick")),
            ("function", Value::str(function)),
            (
                "labels",
                if matches!(previous, Some(CasesRequest::Pick {labels: prior, ..}) if Arc::ptr_eq(labels, prior))
                {
                    Value::Null
                } else {
                    Value::list(labels.iter().map(Value::str).collect())
                },
            ),
            ("case", Value::Int(i64::try_from(*case).unwrap_or(i64::MAX))),
        ]),
    }
}
