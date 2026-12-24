use super::*;
use crate::wire::Key;

/// 配列のキーの並び(テストで使う)。
fn keys(value: &Value) -> Vec<crate::wire::Key> {
    match value {
        Value::Array(entries) => entries.iter().map(|(k, _)| k.clone()).collect(),
        Value::Null | Value::Bool(_) | Value::Int(_) | Value::Str(_) => Vec::new(),
    }
}

#[test]
fn doubling_the_cases_in_a_fork_command_does_not_quadruple_its_size() {
    let size = |count: usize| {
        let labels = (0..count).map(|i| format!("row-{i:04}")).collect();
        let mut request = TestRequest {
            function: "check".to_owned(),
            before_each: vec![],
            throws: None,
            cases: CasesRequest::Listed {
                labels,
                selected: vec![],
            },
            property: None,
        };
        let requests = (0..count)
            .map(|i| {
                if let CasesRequest::Listed { selected, .. } = &mut request.cases {
                    *selected = vec![i];
                }
                request.clone()
            })
            .collect();
        Command::Fork {
            token: "token".to_owned(),
            mutant: 1,
            child: ChildRequest {
                requests,
                isolated: false,
                record: false,
                limits: Vec::new(),
            },
        }
        .to_value()
        .encode()
        .len()
    };
    let small = size(64);
    let large = size(128);
    assert!(large < 3 * small, "{small} -> {large}");
}

#[test]
fn request_to_read_the_output_is_told_apart_from_the_replies() {
    let request = Value::map(vec![("type", Value::str("read_stdout"))]);
    let reply = Value::map(vec![("type", Value::str("done"))]);

    assert!(asks_to_read_stdout(&request));
    assert!(!asks_to_read_stdout(&reply));
}

#[test]
fn run_command_carries_the_cases_to_run() {
    let command = Command::Run(TestRequest {
        function: "Tests\\t".to_owned(),
        before_each: vec!["Tests\\setup".to_owned()],
        throws: None,
        cases: CasesRequest::Listed {
            labels: ["0".to_owned(), "bulk".to_owned()].into(),
            selected: vec![1],
        },
        property: None,
    });

    let value = command.to_value();

    assert_eq!(value.get("function"), Some(&Value::str("Tests\\t")));
    let cases = value.get("cases").unwrap();
    assert_eq!(cases.get("kind"), Some(&Value::str("listed")));
    assert_eq!(
        keys(cases.get("labels").unwrap()),
        vec![Key::Int(0), Key::Int(1)]
    );
    assert_eq!(
        cases
            .get("selected")
            .unwrap()
            .items()
            .unwrap()
            .collect::<Vec<_>>(),
        vec![&Value::Int(1)]
    );
}

#[test]
fn result_reply_is_read_with_its_failures() {
    let value = Value::map(vec![
        ("type", Value::str("result")),
        ("case", Value::Int(2)),
        (
            "failures",
            Value::list(vec![Value::map(vec![
                ("kind", Value::str("assertion")),
                ("message", Value::str(b"m\xE9")),
                ("file", Value::str("/p/t.php")),
                ("line", Value::Int(3)),
                ("expected", Value::str("1")),
                (
                    "trace",
                    Value::list(vec![Value::map(vec![
                        ("file", Value::str("/p/t.php")),
                        ("line", Value::Int(3)),
                        ("function", Value::str("t")),
                    ])]),
                ),
            ])]),
        ),
        ("duration_ns", Value::Int(1500)),
        ("restart", Value::Bool(false)),
    ]);

    let Reply::Result(result) = Reply::from_value(&value).unwrap() else {
        panic!();
    };

    assert_eq!(result.case, Some(2));
    let failure = &result.failures[0];
    assert_eq!(failure.kind, FailureKind::Assertion);
    assert_eq!(failure.message, b"m\xE9");
    assert_eq!(failure.place.as_ref().unwrap().line, 3);
    assert_eq!(failure.expected.as_deref(), Some(&b"1"[..]));
    assert_eq!(failure.actual, None);
    assert_eq!(failure.trace.as_ref().unwrap()[0].function, b"t");
}

/// 例外の失敗を1つ持つ結果。`extra` は、その失敗に足す項目。
fn exception_result(extra: Vec<(&str, Value)>) -> Value {
    let mut failure = vec![
        ("kind", Value::str("exception")),
        ("message", Value::str("m")),
    ];
    failure.extend(extra);
    result_value(
        vec![Value::map(failure)],
        vec![("restart", Value::Bool(false))],
    )
}

#[test]
fn previous_exceptions_of_a_failure_are_read_with_and_without_a_place() {
    let value = exception_result(vec![(
        "previous",
        Value::list(vec![
            Value::map(vec![
                ("message", Value::str("near")),
                ("file", Value::str("/p/t.php")),
                ("line", Value::Int(3)),
            ]),
            Value::map(vec![("message", Value::str("far"))]),
        ]),
    )]);

    let Reply::Result(result) = Reply::from_value(&value).unwrap() else {
        panic!();
    };

    assert_eq!(
        result.failures[0].previous,
        vec![
            Previous {
                message: b"near".to_vec(),
                place: Some(Place {
                    file: b"/p/t.php".to_vec(),
                    line: 3,
                }),
            },
            Previous {
                message: b"far".to_vec(),
                place: None,
            },
        ]
    );
}

#[test]
fn failure_tells_whether_more_previous_exceptions_were_left_out() {
    let stopped = exception_result(vec![("previous_stopped", Value::Bool(true))]);
    let all = exception_result(vec![]);

    let (Reply::Result(stopped), Reply::Result(all)) = (
        Reply::from_value(&stopped).unwrap(),
        Reply::from_value(&all).unwrap(),
    ) else {
        panic!();
    };

    assert!(stopped.failures[0].previous_stopped);
    assert!(!all.failures[0].previous_stopped);
}

#[test]
fn malformed_previous_exceptions_are_an_error_that_names_the_item() {
    for (name, extra, reason) in [
        (
            "not an array",
            ("previous", Value::str("cause")),
            "previous",
        ),
        (
            "without a message",
            (
                "previous",
                Value::list(vec![Value::map(vec![
                    ("file", Value::str("/p/t.php")),
                    ("line", Value::Int(3)),
                ])]),
            ),
            "message",
        ),
        (
            "stopped is not a boolean",
            ("previous_stopped", Value::Int(1)),
            "previous_stopped",
        ),
    ] {
        let error = Reply::from_value(&exception_result(vec![extra])).unwrap_err();

        assert_eq!(error.reason, reason, "{name}");
    }
}

#[test]
fn crash_is_not_a_kind_that_a_worker_can_send() {
    let value = Value::map(vec![
        ("type", Value::str("result")),
        ("case", Value::Null),
        (
            "failures",
            Value::list(vec![Value::map(vec![
                ("kind", Value::str("crash")),
                ("message", Value::str("m")),
            ])]),
        ),
        ("duration_ns", Value::Int(1)),
    ]);

    assert!(Reply::from_value(&value).is_err());
    assert_eq!(FailureKind::Crash.as_str(), "crash");
}

#[test]
fn run_command_to_continue_cases_from_carries_the_labels_and_the_remaining_cases() {
    let command = Command::Run(TestRequest {
        function: "Tests\\t".to_owned(),
        before_each: Vec::new(),
        throws: None,
        cases: CasesRequest::Again {
            function: "provider".to_owned(),
            labels: vec![b"a".to_vec(), b"b\xE9".to_vec()],
            remaining: vec![1],
        },
        property: None,
    });

    let value = command.to_value();

    let cases = value.get("cases").unwrap();
    assert_eq!(cases.get("kind"), Some(&Value::str("again")));
    assert_eq!(cases.get("function"), Some(&Value::str("provider")));
    assert_eq!(
        cases
            .get("labels")
            .unwrap()
            .items()
            .unwrap()
            .collect::<Vec<_>>(),
        vec![&Value::str("a"), &Value::str(b"b\xE9")]
    );
    assert_eq!(
        cases
            .get("remaining")
            .unwrap()
            .items()
            .unwrap()
            .collect::<Vec<_>>(),
        vec![&Value::Int(1)]
    );
}

fn result_value(failures: Vec<Value>, extra: Vec<(&str, Value)>) -> Value {
    let mut entries = vec![
        ("type", Value::str("result")),
        ("case", Value::Null),
        ("failures", Value::list(failures)),
        ("duration_ns", Value::Int(1)),
    ];
    entries.extend(extra);
    Value::map(entries)
}

#[test]
fn harness_failure_without_a_place_and_the_request_to_start_again_are_read_from_a_result() {
    let value = result_value(
        vec![Value::map(vec![
            ("kind", Value::str("harness")),
            ("message", Value::str("m")),
        ])],
        vec![
            ("restart", Value::Bool(true)),
            ("handler", Value::str("理由")),
        ],
    );

    let Reply::Result(result) = Reply::from_value(&value).unwrap() else {
        panic!();
    };

    assert_eq!(result.failures[0].kind, FailureKind::Harness);
    assert_eq!(FailureKind::Harness.as_str(), "harness");
    assert_eq!(result.failures[0].place, None);
    assert!(result.restart);
    assert_eq!(result.handler.as_deref(), Some("理由".as_bytes()));
}

#[test]
fn result_without_the_request_to_start_again_keeps_the_worker() {
    let value = result_value(Vec::new(), vec![("restart", Value::Bool(false))]);

    let Reply::Result(result) = Reply::from_value(&value).unwrap() else {
        panic!();
    };

    assert!(!result.restart);
    assert_eq!(result.handler, None);
}

#[test]
fn result_tells_whether_the_worker_has_skipped_collections_it_has_not_made_up_for() {
    let skipping = result_value(
        Vec::new(),
        vec![
            ("restart", Value::Bool(false)),
            ("deferred", Value::Bool(true)),
        ],
    );
    let normal = result_value(Vec::new(), vec![("restart", Value::Bool(false))]);

    let (Reply::Result(skipping), Reply::Result(normal)) = (
        Reply::from_value(&skipping).unwrap(),
        Reply::from_value(&normal).unwrap(),
    ) else {
        panic!();
    };

    assert!(skipping.deferred);
    assert!(!normal.deferred);
}

#[test]
fn load_failure_may_carry_failures_of_destructors_of_earlier_tests() {
    let load = || {
        (
            "failure",
            Value::map(vec![
                ("kind", Value::str("load")),
                ("message", Value::str("m")),
            ]),
        )
    };
    let plain = Value::map(vec![("type", Value::str("load_failed")), load()]);
    let carrying = Value::map(vec![
        ("type", Value::str("load_failed")),
        load(),
        (
            "failures",
            Value::list(vec![Value::map(vec![
                ("kind", Value::str("cleanup")),
                ("message", Value::str("d")),
            ])]),
        ),
    ]);

    let (Reply::LoadFailed { failures: none, .. }, Reply::LoadFailed { failures: some, .. }) = (
        Reply::from_value(&plain).unwrap(),
        Reply::from_value(&carrying).unwrap(),
    ) else {
        panic!();
    };

    assert!(none.is_empty());
    assert_eq!(some.len(), 1);
    assert_eq!(some[0].kind, FailureKind::Cleanup);
}

#[test]
fn load_failure_carries_its_failure_and_whether_it_was_a_fatal_error() {
    let value = Value::map(vec![
        ("type", Value::str("load_failed")),
        (
            "failure",
            Value::map(vec![
                ("kind", Value::str("load")),
                ("message", Value::str("Fatal error: m")),
                ("file", Value::str("/p/t.php")),
                ("line", Value::Int(6)),
            ]),
        ),
        ("fatal", Value::Bool(true)),
    ]);

    let Reply::LoadFailed { failure, fatal, .. } = Reply::from_value(&value).unwrap() else {
        panic!();
    };

    assert_eq!(failure.kind, FailureKind::Load);
    assert_eq!(FailureKind::Load.as_str(), "load");
    assert_eq!(failure.place.map(|p| p.line), Some(6));
    assert!(fatal);
}

#[test]
fn hits_of_a_result_are_keys_of_four_bytes_each() {
    let mut packed = Vec::new();
    for key in [1u32, 300, 70_000, u32::MAX] {
        packed.extend_from_slice(&key.to_le_bytes());
    }
    let with = result_value(
        Vec::new(),
        vec![
            ("restart", Value::Bool(false)),
            ("hits", Value::str(&packed)),
        ],
    );
    let without = result_value(Vec::new(), vec![("restart", Value::Bool(false))]);
    let broken = result_value(
        Vec::new(),
        vec![
            ("restart", Value::Bool(false)),
            ("hits", Value::str([1, 2, 3])),
        ],
    );

    let (Reply::Result(with), Reply::Result(without)) = (
        Reply::from_value(&with).unwrap(),
        Reply::from_value(&without).unwrap(),
    ) else {
        panic!();
    };

    assert_eq!(with.hits, vec![1, 300, 70_000, u32::MAX]);
    assert!(without.hits.is_empty());
    assert!(Reply::from_value(&broken).is_err());
}

#[test]
fn result_counters_distinguish_missing_zero_and_invalid_values() {
    let result = |extra| {
        let mut fields = vec![("restart", Value::Bool(false))];
        fields.extend(extra);
        Reply::from_value(&result_value(Vec::new(), fields))
    };
    let Reply::Result(absent) = result(vec![]).unwrap() else {
        panic!()
    };
    assert_eq!((absent.executed, absent.executions), (None, None));
    let Reply::Result(present) = result(vec![
        ("executed", Value::Int(0)),
        ("executions", Value::Int(7)),
    ])
    .unwrap() else {
        panic!()
    };
    assert_eq!((present.executed, present.executions), (Some(0), Some(7)));
    for key in ["executed", "executions"] {
        for invalid in [Value::Null, Value::Int(-1), Value::str("0")] {
            assert_eq!(result(vec![(key, invalid)]).unwrap_err().reason, key);
        }
    }
}

#[test]
fn operators_of_a_result_are_read_when_recorded() {
    let with = result_value(
        Vec::new(),
        vec![
            ("restart", Value::Bool(false)),
            ("operators", Value::list(vec![Value::Int(3), Value::Int(1)])),
        ],
    );
    let without = result_value(Vec::new(), vec![("restart", Value::Bool(false))]);
    let empty = result_value(
        Vec::new(),
        vec![
            ("restart", Value::Bool(false)),
            ("operators", Value::list(Vec::new())),
        ],
    );

    let (Reply::Result(with), Reply::Result(without), Reply::Result(empty)) = (
        Reply::from_value(&with).unwrap(),
        Reply::from_value(&without).unwrap(),
        Reply::from_value(&empty).unwrap(),
    ) else {
        panic!();
    };

    assert_eq!(with.operators, Some(vec![3, 1]));
    assert_eq!(without.operators, None);
    assert_eq!(empty.operators, Some(Vec::new()));
}

#[test]
fn unknown_reply_type_is_an_error() {
    let value = Value::map(vec![("type", Value::str("bogus"))]);

    assert!(Reply::from_value(&value).is_err());
}
