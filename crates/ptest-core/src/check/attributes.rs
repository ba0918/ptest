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
                "#[{name}] の引数が、書ける式ではありません({reason})。ptest はソースから値を読むので、文字列や配列をそのまま書いてください。"
            ),
        );
    }
    let what = match attribute.target {
        Target::Function(_) => return,
        Target::Method => "メソッド",
        Target::Closure => "クロージャ",
        Target::Other(what) => what,
    };
    let message = match attribute.kind {
        AttrKind::Test | AttrKind::BeforeEach => format!(
            "#[{name}] は関数にだけ付けられます({what}には付けられません)。名前空間かファイルの最上位に宣言した関数に付けてください。"
        ),
        AttrKind::Cases
        | AttrKind::CasesFrom
        | AttrKind::Throws
        | AttrKind::Skip
        | AttrKind::Isolated
        | AttrKind::Runs => format!(
            "#[{name}] は #[Test] の付いた関数にだけ付けられます({what}には付けられません)。#[Test] の関数に付けてください。"
        ),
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
                    "同じ関数に #[{}] が {} 個付いています。1つにしてください。",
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
                    "#[{}] は、ファイルの最上位か名前空間の直下に宣言した関数にだけ付けられます。ブロックや関数の本体の外に関数を移してください。",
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
                        "#[{}] は #[Test] の付いた関数にだけ付けられます。{} に #[Test] を付けるか、#[{}] を削除してください。",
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
                "{} に #[Test] と #[BeforeEach] の両方が付いています。どちらか一方にしてください。",
                function.qualified_name
            ),
        );
    }
    if function.params > 0 {
        found.add(
            &[before_each.line],
            format!(
                "#[BeforeEach] の関数 {} は引数を取れません。引数を削除してください。",
                function.qualified_name
            ),
        );
    }
    if !found.file.is_test_file() {
        found.add(
            &[before_each.line],
            "#[Test] の関数が無いファイルに #[BeforeEach] があります。#[BeforeEach] は同じファイルのテストにだけ掛かるので、テストのあるファイルに移すか、削除してください。".to_owned(),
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
            "1つのテストに #[Cases] と #[CasesFrom] の両方が付いています。どちらか一方にしてください。".to_owned(),
        );
    }
    if let Some(skip) = first(AttrKind::Skip)
        && let Ok(AttrArgs::Skip(reason)) = &skip.args
        && reason.as_deref().is_none_or(|r| r.trim().is_empty())
    {
        found.add(
            &[skip.line],
            "#[Skip] に理由がありません。#[Skip('理由')] のように、スキップする理由を書いてください。".to_owned(),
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
                "テスト関数 {} は引数を取りますが、#[Cases] も #[CasesFrom] もありません。組を渡すか、引数を削除してください。",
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
                        "PBT のテスト {name} に #[{}] が付いています。PBT のテストは値を Draw から取るので、組は渡せません。#[{}] を削除するか、Draw の引数を削除してください。",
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
                "テスト関数 {name} は、Ptest\\Draw の他にも引数を取ります。PBT のテストの引数は Draw $d の1つだけにし、他の値は Draw から取ってください。"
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
                "#[Runs] は PBT のテスト(Ptest\\Draw の引数1つを受け取るテスト関数)にだけ付けられます。{name} に #[Runs] は効かないので、削除してください。"
            ),
        );
    }
    if let Ok(AttrArgs::Runs(count)) = &runs.args
        && *count < 1
    {
        found.add(
            &[runs.line],
            format!("#[Runs] の数が {count} です。試行の数は 1 以上の整数で書いてください。"),
        );
    }
}

/// `#[Cases]` の組の誤り(0件、キーの重複、要素の数)。
fn case_problems(cases: &[CaseFact], function: &FunctionFact) -> Vec<String> {
    if cases.is_empty() {
        return vec!["#[Cases] に組が1つもありません。組を1つ以上書いてください。".to_owned()];
    }
    let mut messages = Vec::new();
    for key in repeated_keys(cases) {
        messages.push(format!(
            "#[Cases] の組のキー {key} が重複しています。PHP は同じキーの組を1つにまとめるので、キーが重ならないように直してください。"
        ));
    }
    for (position, case) in cases.iter().enumerate() {
        let too_few = case.elements < function.required_params;
        let too_many = !function.variadic && case.elements > function.params;
        if too_few || too_many {
            messages.push(format!(
                "#[Cases] の {} 番目の組の要素は {} 個ですが、{} の引数は必須が {} 個、全部で {} 個です。組の要素の数を引数に合わせてください。",
                position + 1,
                case.elements,
                function.qualified_name,
                function.required_params,
                if function.variadic {
                    "可変長".to_owned()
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
        ArgError::Named => "属性の引数に名前は付けられません".to_owned(),
        ArgError::Spread => "属性の引数に展開や参照は使えません".to_owned(),
        ArgError::Count => match kind {
            AttrKind::Test => "#[Test] に渡せる引数は表示名の1つだけです".to_owned(),
            AttrKind::Skip => "#[Skip] に渡せる引数は理由の1つだけです".to_owned(),
            AttrKind::CasesFrom => {
                "#[CasesFrom] には、組を返す関数の名前を1つ渡してください".to_owned()
            }
            AttrKind::Throws => "#[Throws] には、例外のクラス名を1つ渡してください".to_owned(),
            AttrKind::Cases => "#[Cases] には、組の配列を1つ渡してください".to_owned(),
            AttrKind::BeforeEach | AttrKind::Isolated => {
                format!("#[{}] は引数を取りません", kind.name())
            }
            AttrKind::Runs => "#[Runs] には、試行の数を1つ渡してください".to_owned(),
        },
        ArgError::NotString => {
            "表示名、理由、関数名は、文字列をそのまま書いてください(定数や式は使えません)"
                .to_owned()
        }
        ArgError::NotClassName => {
            "#[Throws] の引数は、クラス名::class の形で書いてください".to_owned()
        }
        ArgError::CasesNotArray => {
            "#[Cases] の引数は、組の配列をそのまま書いてください(定数や式は使えません)".to_owned()
        }
        ArgError::CasesSpread => "#[Cases] の組の一覧に、展開や参照は使えません".to_owned(),
        ArgError::CaseKey => "組のキーは、文字列か整数をそのまま書いてください".to_owned(),
        ArgError::CaseNotArray => {
            "組は配列をそのまま書いてください(定数や式は使えません)".to_owned()
        }
        ArgError::CaseSpread => "組の中に、展開や参照は使えません".to_owned(),
        ArgError::NotUtf8 => {
            "表示名、理由、関数名、組のキーは、エスケープを解釈した後の値も UTF-8 として正しい文字列で書いてください".to_owned()
        }
        ArgError::NotInteger => {
            "#[Runs] の引数は、整数をそのまま書いてください(定数、式、文字列は使えません)".to_owned()
        }
        ArgError::CaseElementKey => {
            "組の要素にキーは書けません。キーを付けずに、引数の順に並べてください".to_owned()
        }
    }
}
