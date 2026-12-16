//! 属性の誤りの判定。

use std::collections::HashMap;

use crate::discovery::DiscoveredFile;
use crate::discovery::attribute::{ArgError, AttrArgs, AttrKind, CaseFact, CaseKey};
use crate::discovery::collect::{AttributeFact, Facts, FunctionFact, Placement, Target};
use crate::problem::{Location, Problem, ProblemKind};

/// `#[Test]` の付いた関数にだけ付けられる属性。
const MODIFIERS: [AttrKind; 6] = [
    AttrKind::Cases,
    AttrKind::CasesFrom,
    AttrKind::Throws,
    AttrKind::Skip,
    AttrKind::Isolated,
    AttrKind::Runs,
];

/// 1つのファイルの属性の誤りを全て返す。
pub fn attribute_problems(file: &DiscoveredFile, facts: &Facts) -> Vec<Problem> {
    let mut found = Found {
        file,
        problems: Vec::new(),
    };
    for attribute in &facts.attributes {
        check_attribute(&mut found, attribute);
    }
    for (function, attributes) in facts.functions.iter().zip(facts.function_attributes()) {
        if !attributes.is_empty() {
            check_function(&mut found, function, &attributes);
        }
    }
    found.problems
}

struct Found<'a> {
    file: &'a DiscoveredFile,
    problems: Vec<Problem>,
}

impl Found<'_> {
    fn add(&mut self, lines: &[u32], message: String) {
        let locations = lines
            .iter()
            .map(|line| Location {
                file: self.file.file.path.clone(),
                line: *line,
            })
            .collect();
        self.problems
            .push(Problem::new(ProblemKind::Attribute, message, locations));
    }
}

/// 属性1つについて、引数の書き方と、付いている対象の種類を見る。
fn check_attribute(found: &mut Found<'_>, attribute: &AttributeFact) {
    let name = attribute.kind.name();
    if let Err(error) = attribute.args {
        let reason = arg_error_text(attribute.kind, error);
        found.add(
            &[attribute.line],
            format!(
                "Unsupported argument expression for #[{name}] ({reason}). ptest reads values from source; use literal strings or arrays."
            ),
        );
    }
    let what = match attribute.target {
        Target::Function(_) => return,
        Target::Method => "method",
        Target::Closure => "closure",
        Target::Other(what) => what,
    };
    let message = match attribute.kind {
        AttrKind::Test | AttrKind::BeforeEach => {
            format!("#[{name}] requires a top-level function in a file or namespace, not a {what}.")
        }
        AttrKind::Cases
        | AttrKind::CasesFrom
        | AttrKind::Throws
        | AttrKind::Skip
        | AttrKind::Isolated
        | AttrKind::Runs => format!("#[{name}] requires a function marked #[Test], not a {what}."),
    };
    found.add(&[attribute.line], message);
}

/// 関数1つに付いた属性の組み合わせを見る。
fn check_function(found: &mut Found<'_>, function: &FunctionFact, attributes: &[&AttributeFact]) {
    let of_kind = |kind: AttrKind| -> Vec<&AttributeFact> {
        attributes
            .iter()
            .copied()
            .filter(|a| a.kind == kind)
            .collect()
    };
    let lines = |list: &[&AttributeFact]| -> Vec<u32> { list.iter().map(|a| a.line).collect() };
    for kind in AttrKind::ALL {
        let same = of_kind(kind);
        if same.len() > 1 {
            found.add(
                &lines(&same),
                format!(
                    "Found #[{}] {} times on one function. Keep only one.",
                    kind.name(),
                    same.len()
                ),
            );
        }
    }
    let test = of_kind(AttrKind::Test).first().copied();
    let before_each = of_kind(AttrKind::BeforeEach).first().copied();
    for attribute in [test, before_each].into_iter().flatten() {
        if function.placement != Placement::TopLevel {
            found.add(
                &[attribute.line],
                format!(
                    "#[{}] requires a top-level function in a file or namespace. Move the function outside any block or function body.",
                    attribute.kind.name()
                ),
            );
        }
    }
    if let Some(before_each) = before_each {
        check_before_each(found, function, before_each, test.is_some());
    }
    match test {
        Some(test) => check_test(found, function, test, attributes),
        None => {
            for attribute in attributes.iter().filter(|a| MODIFIERS.contains(&a.kind)) {
                found.add(
                    &[attribute.line],
                    format!(
                        "#[{}] requires a function marked #[Test]. Add #[Test] to {} or remove #[{}].",
                        attribute.kind.name(),
                        function.qualified_name,
                        attribute.kind.name()
                    ),
                );
            }
        }
    }
}

fn check_before_each(
    found: &mut Found<'_>,
    function: &FunctionFact,
    before_each: &AttributeFact,
    is_test: bool,
) {
    if is_test {
        found.add(
            &[before_each.line],
            format!(
                "{} has both #[Test] and #[BeforeEach]. Keep only one.",
                function.qualified_name
            ),
        );
    }
    if function.params > 0 {
        found.add(
            &[before_each.line],
            format!(
                "#[BeforeEach] function {} cannot take arguments. Remove the parameters.",
                function.qualified_name
            ),
        );
    }
    if !found.file.is_test_file() {
        found.add(
            &[before_each.line],
            "#[BeforeEach] has no #[Test] functions in this file. It only applies within the same file. Move it to a test file or remove it.".to_owned(),
        );
    }
}

fn check_test(
    found: &mut Found<'_>,
    function: &FunctionFact,
    test: &AttributeFact,
    attributes: &[&AttributeFact],
) {
    let first = |kind: AttrKind| attributes.iter().copied().find(|a| a.kind == kind);
    let cases = first(AttrKind::Cases);
    let cases_from = first(AttrKind::CasesFrom);
    if let (Some(_), Some(cases_from)) = (cases, cases_from) {
        found.add(
            &[cases_from.line],
            "A test cannot have both #[Cases] and #[CasesFrom]. Keep only one.".to_owned(),
        );
    }
    if let Some(skip) = first(AttrKind::Skip)
        && let Ok(AttrArgs::Skip(reason)) = &skip.args
        && reason.as_deref().is_none_or(|r| r.trim().is_empty())
    {
        found.add(
            &[skip.line],
            "#[Skip] requires a reason. Use #[Skip('reason')].".to_owned(),
        );
    }
    if let Some(cases) = cases
        && let Ok(AttrArgs::Cases(list)) = &cases.args
    {
        for message in case_problems(list, function) {
            found.add(&[cases.line], message);
        }
    }
    check_pbt(found, function, attributes);
    let draw_with_others = function.params > 1 && function.mentions_draw;
    if function.params > 0
        && cases.is_none()
        && cases_from.is_none()
        && !function.draws
        && !draw_with_others
    {
        found.add(
            &[test.line],
            format!(
                "Test function {} takes arguments but has neither #[Cases] nor #[CasesFrom]. Supply cases or remove the parameters.",
                function.qualified_name
            ),
        );
    }
}

/// PBT のテスト(`Ptest\Draw` を受け取るテスト関数)と `#[Runs]` の誤り。
fn check_pbt(found: &mut Found<'_>, function: &FunctionFact, attributes: &[&AttributeFact]) {
    let first = |kind: AttrKind| attributes.iter().copied().find(|a| a.kind == kind);
    let name = &function.qualified_name;
    if function.draws {
        for kind in [AttrKind::Cases, AttrKind::CasesFrom] {
            if let Some(attribute) = first(kind) {
                found.add(
                    &[attribute.line],
                    format!(
                        "Property test {name} has #[{}]. Property tests draw values from Draw instead of taking cases. Remove #[{}] or the Draw parameter.",
                        kind.name(),
                        kind.name()
                    ),
                );
            }
        }
    } else if function.params > 1 && function.mentions_draw {
        found.add(
            &[function.line],
            format!(
                "Test function {name} takes extra parameters besides Ptest\\Draw. Use only Draw $d and draw other values from it."
            ),
        );
    }
    let Some(runs) = first(AttrKind::Runs) else {
        return;
    };
    if !function.draws {
        found.add(
            &[runs.line],
            format!(
                "#[Runs] only applies to property tests with a single Ptest\\Draw parameter. Remove #[Runs] from {name}."
            ),
        );
    }
    if let Ok(AttrArgs::Runs(count)) = &runs.args
        && *count < 1
    {
        found.add(
            &[runs.line],
            format!("Invalid #[Runs] count {count}. Use a positive integer."),
        );
    }
}

/// `#[Cases]` の組の誤り(0件、キーの重複、要素の数)。
fn case_problems(cases: &[CaseFact], function: &FunctionFact) -> Vec<String> {
    if cases.is_empty() {
        return vec!["#[Cases] requires at least one case.".to_owned()];
    }
    let mut messages = Vec::new();
    for key in repeated_keys(cases) {
        messages.push(format!(
            "Duplicate #[Cases] key {key}. PHP merges cases with identical keys. Use unique keys."
        ));
    }
    for (position, case) in cases.iter().enumerate() {
        let too_few = case.elements < function.required_params;
        let too_many = !function.variadic && case.elements > function.params;
        if too_few || too_many {
            messages.push(format!(
                "#[Cases] case {} has {} elements, but {} takes {} required parameters and {} total. Match the case size to the parameters.",
                position + 1,
                case.elements,
                function.qualified_name,
                function.required_params,
                if function.variadic {
                    "variadic".to_owned()
                } else {
                    function.params.to_string()
                },
            ));
        }
    }
    messages
}

/// PHP が配列のキーを決める規則で、2回以上使われるキー。書いた順。
fn repeated_keys(cases: &[CaseFact]) -> Vec<String> {
    #[derive(PartialEq, Eq, Hash)]
    enum Key<'a> {
        Int(i64),
        Str(&'a str),
    }
    let mut next: Option<i64> = None;
    let mut counts: HashMap<Key<'_>, usize> = HashMap::new();
    let mut repeated = Vec::new();
    for case in cases {
        let key = match &case.key {
            CaseKey::Str(text) => Key::Str(text),
            CaseKey::Int(value) => Key::Int(*value),
            CaseKey::Implicit => Key::Int(next.unwrap_or(0)),
        };
        if let Key::Int(value) = key
            && next.is_none_or(|n| value >= n)
        {
            next = Some(value.saturating_add(1));
        }
        let shown = match &key {
            Key::Int(value) => value.to_string(),
            Key::Str(text) => format!("'{text}'"),
        };
        let count = counts.entry(key).or_insert(0);
        *count += 1;
        if *count == 2 {
            repeated.push(shown);
        }
    }
    repeated
}

/// 引数が書ける式でない理由の説明。
fn arg_error_text(kind: AttrKind, error: ArgError) -> String {
    match error {
        ArgError::Named => "named attribute arguments are not supported".to_owned(),
        ArgError::Spread => "attribute arguments cannot use unpacking or references".to_owned(),
        ArgError::Count => match kind {
            AttrKind::Test => "#[Test] accepts only a display name".to_owned(),
            AttrKind::Skip => "#[Skip] accepts only a reason".to_owned(),
            AttrKind::CasesFrom => {
                "#[CasesFrom] requires one function name that provides cases".to_owned()
            }
            AttrKind::Throws => "#[Throws] requires one exception class name".to_owned(),
            AttrKind::Cases => "#[Cases] requires one array of cases".to_owned(),
            AttrKind::BeforeEach | AttrKind::Isolated => {
                format!("#[{}] takes no arguments", kind.name())
            }
            AttrKind::Runs => "#[Runs] requires one trial count".to_owned(),
        },
        ArgError::NotString => {
            "use string literals for display names, reasons and function names, not constants or expressions"
                .to_owned()
        }
        ArgError::NotClassName => {
            "use ClassName::class for #[Throws]".to_owned()
        }
        ArgError::CasesNotArray => {
            "#[Cases] requires an array literal, not a constant or expression".to_owned()
        }
        ArgError::CasesSpread => "#[Cases] does not support unpacking or references in the case list".to_owned(),
        ArgError::CaseKey => "case keys must be string or integer literals".to_owned(),
        ArgError::CaseNotArray => {
            "each case must be an array literal, not a constant or expression".to_owned()
        }
        ArgError::CaseSpread => "cases cannot contain unpacking or references".to_owned(),
        ArgError::NotUtf8 => {
            "display names, reasons, function names and case keys must be valid UTF-8 after escape processing".to_owned()
        }
        ArgError::NotInteger => {
            "#[Runs] requires an integer literal, not a constant, expression or string".to_owned()
        }
        ArgError::CaseElementKey => {
            "case elements cannot have keys. List values in parameter order".to_owned()
        }
    }
}
