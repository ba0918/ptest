//! ワーカーの返事の型と必須項目を検査し、本体で扱う型に変換する。
use super::{
    CaseResult, Counterexample, Difference, Differences, Drawn, Failure, FailureKind, Frame,
    MissingRecords, Notice, NoticeKind, Place, Previous, ProcessProblem, ProtocolError, Reply,
    SentValues, ServerKind, SingleServer, parse_seed,
};
use crate::wire::{self, Value};

fn invalid(reason: &str) -> ProtocolError {
    ProtocolError {
        reason: reason.to_owned(),
    }
}

fn bytes(value: &Value, key: &str) -> Result<Vec<u8>, ProtocolError> {
    value
        .get(key)
        .and_then(Value::as_bytes)
        .map(<[u8]>::to_vec)
        .ok_or_else(|| invalid(key))
}

fn optional_bytes(value: &Value, key: &str) -> Result<Option<Vec<u8>>, ProtocolError> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Str(text)) => Ok(Some(text.clone())),
        Some(Value::Bool(_) | Value::Int(_) | Value::Array(_)) => Err(invalid(key)),
    }
}

fn line(value: &Value, key: &str) -> Result<u32, ProtocolError> {
    value
        .get(key)
        .and_then(Value::as_int)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| invalid(key))
}

/// `file` と `line` があれば、場所にする。行の無い場所(内部の関数など)は場所なしとする。
fn place(value: &Value) -> Result<Option<Place>, ProtocolError> {
    let Some(file) = optional_bytes(value, "file")? else {
        return Ok(None);
    };
    let line = line(value, "line")?;
    if file.is_empty() || line == 0 {
        return Ok(None);
    }
    Ok(Some(Place { file, line }))
}

/// 真偽値。無ければ `false`。
fn flag(value: &Value, key: &str) -> Result<bool, ProtocolError> {
    match value.get(key) {
        None => Ok(false),
        Some(flag) => flag.as_bool().ok_or_else(|| invalid(key)),
    }
}

fn failure(value: &Value) -> Result<Failure, ProtocolError> {
    let kind = FailureKind::parse(&bytes(value, "kind")?).ok_or_else(|| invalid("kind"))?;
    let trace = match value.get("trace") {
        None | Some(Value::Null) => None,
        Some(frames) => Some(
            frames
                .items()
                .ok_or_else(|| invalid("trace"))?
                .map(|frame| {
                    Ok(Frame {
                        place: Place {
                            file: bytes(frame, "file")?,
                            line: line(frame, "line")?,
                        },
                        function: bytes(frame, "function")?,
                    })
                })
                .collect::<Result<Vec<_>, ProtocolError>>()?,
        ),
    };
    let previous = match value.get("previous") {
        None => Vec::new(),
        Some(causes) => causes
            .items()
            .ok_or_else(|| invalid("previous"))?
            .map(|cause| {
                Ok(Previous {
                    message: bytes(cause, "message")?,
                    place: place(cause)?,
                })
            })
            .collect::<Result<Vec<_>, ProtocolError>>()?,
    };
    Ok(Failure {
        kind,
        message: bytes(value, "message")?,
        place: place(value)?,
        expected: optional_bytes(value, "expected")?,
        actual: optional_bytes(value, "actual")?,
        differences: differences(value)?,
        trace,
        previous,
        previous_stopped: flag(value, "previous_stopped")?,
    })
}

/// 文字列の並び。
fn texts(value: &Value, key: &str) -> Result<Vec<Vec<u8>>, ProtocolError> {
    value
        .get(key)
        .and_then(Value::items)
        .ok_or_else(|| invalid(key))?
        .map(|item| {
            item.as_bytes()
                .map(<[u8]>::to_vec)
                .ok_or_else(|| invalid(key))
        })
        .collect()
}

/// 失敗の内容の `differences`、`differences_stopped`、`diff`。`differences` が無ければ `None`。
fn differences(value: &Value) -> Result<Option<Box<Differences>>, ProtocolError> {
    let Some(entries) = value.get("differences") else {
        return Ok(None);
    };
    let entries = entries
        .items()
        .ok_or_else(|| invalid("differences"))?
        .map(|entry| {
            let line = match entry.get("line") {
                None => None,
                Some(line) => Some(
                    line.as_int()
                        .and_then(|n| u64::try_from(n).ok())
                        .ok_or_else(|| invalid("differences"))?,
                ),
            };
            Ok(Difference {
                path: optional_bytes(entry, "path")?,
                line,
                expected: optional_bytes(entry, "expected")?,
                actual: optional_bytes(entry, "actual")?,
            })
        })
        .collect::<Result<Vec<_>, ProtocolError>>()?;
    let stopped = flag(value, "differences_stopped")?;
    let diff = value.get("diff").ok_or_else(|| invalid("diff"))?;
    Ok(Some(Box::new(Differences {
        entries,
        stopped,
        expected_lines: texts(diff, "expected")?,
        actual_lines: texts(diff, "actual")?,
    })))
}

/// 通過記録のキー(1つ4バイト、リトルエンディアン)。無ければ空。
fn hits(value: &Value) -> Result<Vec<u32>, ProtocolError> {
    match value.get("hits") {
        None => Ok(Vec::new()),
        Some(Value::Str(packed)) if packed.len() % 4 == 0 => Ok(packed
            .as_chunks::<4>()
            .0
            .iter()
            .map(|key| u32::from_le_bytes(*key))
            .collect()),
        Some(_) => Err(invalid("hits")),
    }
}

fn int(value: &Value, key: &str) -> Result<i64, ProtocolError> {
    value
        .get(key)
        .and_then(Value::as_int)
        .ok_or_else(|| invalid(key))
}

fn optional_int(value: &Value, key: &str) -> Result<Option<i64>, ProtocolError> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Int(n)) => Ok(Some(*n)),
        Some(_) => Err(invalid(key)),
    }
}

fn unsigned(value: &Value, key: &str) -> Result<u64, ProtocolError> {
    value
        .as_int()
        .and_then(|n| u64::try_from(n).ok())
        .ok_or_else(|| invalid(key))
}

/// 未記録なら項目自体が無い。明示的な null は数値ではない。
fn optional_counter(value: &Value, key: &str) -> Result<Option<u64>, ProtocolError> {
    value.get(key).map(|count| unsigned(count, key)).transpose()
}

fn counter(value: &Value, key: &str) -> Result<u64, ProtocolError> {
    optional_counter(value, key)?.ok_or_else(|| invalid(key))
}

fn operators(numbers: &Value) -> Result<Vec<u64>, ProtocolError> {
    numbers
        .items()
        .ok_or_else(|| invalid("operators"))?
        .map(|n| unsigned(n, "operators"))
        .collect()
}

/// テスト1件の結果(`result` と `collected` の返事)。
fn case_result(value: &Value) -> Result<CaseResult, ProtocolError> {
    let case = match value.get("case") {
        None | Some(Value::Null) => None,
        Some(index) => Some(
            index
                .as_int()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| invalid("case"))?,
        ),
    };
    let failures = value
        .get("failures")
        .and_then(Value::items)
        .ok_or_else(|| invalid("failures"))?
        .map(failure)
        .collect::<Result<_, _>>()?;
    let duration_ns = counter(value, "duration_ns")?;
    // 出力は、ワーカーの標準出力から読んで、受け取った側が添える
    Ok(CaseResult {
        browser: optional_bytes(value, "browser")?
            .map(|b| serde_json::from_slice(&b).map_err(|_| invalid("browser")))
            .transpose()?,
        case,
        failures,
        duration_ns,
        output: Vec::new(),
        restart: value
            .get("restart")
            .and_then(Value::as_bool)
            .ok_or_else(|| invalid("restart"))?,
        handler: optional_bytes(value, "handler")?.map(Vec::into_boxed_slice),
        deferred: match value.get("deferred") {
            None => false,
            Some(deferred) => deferred.as_bool().ok_or_else(|| invalid("deferred"))?,
        },
        hits: hits(value)?,
        operators: value.get("operators").map(operators).transpose()?,
        executed: optional_counter(value, "executed")?,
        processes: match value.get("single") {
            None => None,
            Some(single) => Some(Box::new(SentValues {
                single: single_servers(single)?,
            })),
        },
        outputs: match value.get("outputs") {
            None => None,
            Some(count) => Some(count_of(count).ok_or_else(|| invalid("outputs"))?),
        },
        seed: match value.get("seed") {
            None => None,
            Some(seed) => Some(
                seed.as_bytes()
                    .and_then(parse_seed)
                    .ok_or_else(|| invalid("seed"))?,
            ),
        },
        counterexample: value
            .get("property")
            .map(counterexample)
            .transpose()?
            .map(Box::new),
        unrecorded: false,
        executions: optional_counter(value, "executions")?,
        epoch: optional_counter(value, "epoch")?.unwrap_or(0),
        late: match value.get("late") {
            None => Vec::new(),
            Some(late) => late_sides(late)?,
        },
    })
}

/// プロセス1つのサーバー。SAPI の名前から、サーバーの名前から、そこで実行した mutant の演算子の番号の並びへの
/// 配列。
fn single_servers(value: &Value) -> Result<Vec<SingleServer>, ProtocolError> {
    let Value::Array(kinds) = value else {
        return Err(invalid("single"));
    };
    let mut servers = Vec::new();
    for (sapi, named) in kinds {
        let kind = match sapi {
            wire::Key::Str(sapi) if sapi == b"cli-server" => ServerKind::BuiltIn,
            wire::Key::Str(sapi) if sapi == b"fpm-fcgi" => ServerKind::Fpm,
            _ => return Err(invalid("single")),
        };
        let Value::Array(named) = named else {
            return Err(invalid("single"));
        };
        for (key, numbers) in named {
            servers.push(SingleServer {
                kind,
                name: match key {
                    wire::Key::Str(name) => String::from_utf8_lossy(name).into_owned(),
                    wire::Key::Int(name) => name.to_string(),
                },
                operators: operators(numbers)?,
            });
        }
    }
    Ok(servers)
}

/// 後で決まった分岐の側の並び(1つ [`wire::LATE_SIZE`] バイト: テストの番号とキー、リトルエンディアン)。
fn late_sides(bytes: &Value) -> Result<Vec<(u64, u32)>, ProtocolError> {
    let bytes = bytes.as_bytes().ok_or_else(|| invalid("late"))?;
    let (sides, rest) = bytes.as_chunks::<{ wire::LATE_SIZE }>();
    if !rest.is_empty() {
        return Err(invalid("late"));
    }
    Ok(sides
        .iter()
        .map(|side| {
            let (epoch, key) = side.split_at(8);
            (
                u64::from_le_bytes(epoch.try_into().expect("8 bytes")),
                u32::from_le_bytes(key.try_into().expect("4 bytes")),
            )
        })
        .collect())
}

fn choices(value: &Value) -> Result<Option<Vec<i64>>, ProtocolError> {
    value
        .get("choices")
        .map(|list| {
            list.items()
                .ok_or_else(|| invalid("choices"))?
                .map(|v| {
                    v.as_int()
                        .filter(|&n| n >= 0)
                        .ok_or_else(|| invalid("choice"))
                })
                .collect()
        })
        .transpose()
}

fn counterexample(value: &Value) -> Result<Counterexample, ProtocolError> {
    Ok(Counterexample {
        choices: choices(value)?,
        runs: counter(value, "runs")?,
        shrinks: counter(value, "shrinks")?,
        values: value
            .get("counterexample")
            .and_then(Value::items)
            .ok_or_else(|| invalid("counterexample"))?
            .map(|drawn| {
                Ok(Drawn {
                    label: optional_bytes(drawn, "label")?,
                    place: place(drawn)?,
                    value: bytes(drawn, "value")?,
                })
            })
            .collect::<Result<_, _>>()?,
    })
}

fn count_of(value: &Value) -> Option<usize> {
    value.as_int().and_then(|n| usize::try_from(n).ok())
}

impl Reply {
    pub fn from_value(value: &Value) -> Result<Reply, ProtocolError> {
        let kind = bytes(value, "type")?;
        match kind.as_slice() {
            b"hello" => Ok(Reply::Hello {
                token: bytes(value, "token")?,
            }),
            b"ready" => Ok(Reply::Ready),
            b"loaded" => Ok(Reply::Loaded),
            b"load_failed" => Ok(Reply::LoadFailed {
                failure: failure(value.get("failure").ok_or_else(|| invalid("failure"))?)?,
                fatal: match value.get("fatal") {
                    None => false,
                    Some(fatal) => fatal.as_bool().ok_or_else(|| invalid("fatal"))?,
                },
                failures: match value.get("failures") {
                    None => Vec::new(),
                    Some(failures) => failures
                        .items()
                        .ok_or_else(|| invalid("failures"))?
                        .map(failure)
                        .collect::<Result<_, _>>()?,
                },
            }),
            b"cases" => Ok(Reply::Cases {
                labels: value
                    .get("labels")
                    .and_then(Value::items)
                    .ok_or_else(|| invalid("labels"))?
                    .map(|label| match label {
                        Value::Str(text) => Ok(text.clone()),
                        Value::Int(n) => Ok(n.to_string().into_bytes()),
                        Value::Null | Value::Bool(_) | Value::Array(_) => Err(invalid("labels")),
                    })
                    .collect::<Result<_, _>>()?,
                hits: hits(value)?,
            }),
            b"next_input" => Ok(Reply::NextInput {
                choices: choices(value)?,
                hits: hits(value)?,
                discarded: value
                    .get("discarded")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| invalid("discarded"))?,
            }),
            b"trial" => Ok(Reply::Trial {
                run: value
                    .get("run")
                    .and_then(Value::as_int)
                    .and_then(|n| u64::try_from(n).ok())
                    .ok_or_else(|| invalid("run"))?,
                outputs: value
                    .get("outputs")
                    .and_then(count_of)
                    .ok_or_else(|| invalid("outputs"))?,
            }),
            b"result" => Ok(Reply::Result(case_result(value)?)),
            b"counterexample" => {
                // 反例は失敗した試行のものなので、失敗の無いものは受け取らない(作り直しで、テストが成功に
                // ならないように)
                let result = case_result(value)?;
                if result.failures.is_empty() {
                    return Err(invalid("failures"));
                }
                Ok(Reply::Counterexample(result))
            }
            b"collected" => Ok(Reply::Collected(case_result(value)?)),
            b"done" => Ok(Reply::Done),
            b"load_hits" => Ok(Reply::LoadHits {
                hits: hits(value)?,
                sockets: optional_int(value, "sockets")?,
            }),
            b"sockets" => Ok(Reply::Sockets {
                count: optional_int(value, "count")?,
            }),
            b"forked" => Ok(Reply::Forked {
                pid: int(value, "pid")?,
            }),
            b"fork_failed" => Ok(Reply::ForkFailed {
                errno: int(value, "errno")?,
            }),
            b"wait_failed" => Ok(Reply::WaitFailed {
                errno: int(value, "errno")?,
            }),
            b"reaped" => Ok(Reply::Reaped {
                exited: optional_int(value, "exited")?,
                signal: optional_int(value, "signal")?,
            }),
            b"mismatch" => Ok(Reply::Mismatch {
                message: bytes(value, "message")?,
            }),
            b"unrecoverable" => Ok(Reply::Unrecoverable {
                message: bytes(value, "message")?,
            }),
            b"switch_failed" => Ok(Reply::SwitchFailed {
                message: bytes(value, "message")?,
            }),
            b"coverage_unavailable" => Ok(Reply::CoverageUnavailable {
                message: bytes(value, "message")?,
            }),
            b"process_problem" => {
                let list = |key| -> Result<Vec<String>, ProtocolError> {
                    Ok(texts(value, key)?
                        .into_iter()
                        .map(|name| String::from_utf8_lossy(&name).into_owned())
                        .collect())
                };
                let names = list("names")?;
                match bytes(value, "problem")?.as_slice() {
                    b"mismatch" => Ok(Reply::Process(ProcessProblem::Mismatch(names))),
                    b"missing" => Ok(Reply::Process(ProcessProblem::Missing(Box::new(
                        MissingRecords {
                            targets: names,
                            unwritten: list("unwritten")?,
                            servers: list("servers")?,
                            passed: value
                                .get("passed")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                        },
                    )))),
                    _ => Err(invalid("problem")),
                }
            }
            b"notice" => {
                let kind = match bytes(value, "kind")?.as_slice() {
                    b"deprecation" => NoticeKind::Deprecation,
                    b"warning" => NoticeKind::Warning,
                    _ => return Err(invalid("kind")),
                };
                Ok(Reply::Notice(Notice {
                    kind,
                    message: bytes(value, "message")?,
                    place: place(value)?,
                    in_test: value
                        .get("in_test")
                        .and_then(Value::as_bool)
                        .ok_or_else(|| invalid("in_test"))?,
                }))
            }
            _ => Err(invalid("type")),
        }
    }
}
