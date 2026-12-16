//! text 形式の色と、端末での文字の幅。
//!
//! 色は端末の基本の 16 色だけを使う(端末の配色の設定に従わせるため)。標準出力が端末でないときは、色を
//! 付けずに同じ文字列を返す。

use std::time::Duration;

/// 色を付けるかどうか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paint {
    pub color: bool,
}

impl Paint {
    fn wrap(self, code: &str, text: &str) -> String {
        if self.color && !text.is_empty() {
            format!("\u{1b}[{code}m{text}\u{1b}[0m")
        } else {
            text.to_owned()
        }
    }

    pub fn bold(self, text: &str) -> String {
        self.wrap("1", text)
    }

    pub fn red(self, text: &str) -> String {
        self.wrap("31", text)
    }

    pub fn red_bold(self, text: &str) -> String {
        self.wrap("31;1", text)
    }

    pub fn green(self, text: &str) -> String {
        self.wrap("32", text)
    }

    pub fn yellow(self, text: &str) -> String {
        self.wrap("33", text)
    }

    pub fn yellow_bold(self, text: &str) -> String {
        self.wrap("33;1", text)
    }

    pub fn cyan(self, text: &str) -> String {
        self.wrap("36", text)
    }

    /// 補足の灰色(明るい黒)。
    pub fn gray(self, text: &str) -> String {
        self.wrap("90", text)
    }
}

/// 端末で `text` が占める列の数(色の制御文字を含まない文字列)。東アジアの全角の文字を 2 列と数える。
pub fn width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

fn char_width(c: char) -> usize {
    let c = u32::from(c);
    let wide = matches!(c,
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3041..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x20000..=0x3FFFD);
    if wide { 2 } else { 1 }
}

/// 色の制御文字を含む `text` を、端末で `columns` 列までに切り詰める。切り詰めたら、最後に `…` を置いて色を
/// 戻す。
pub fn clip(text: &str, columns: usize) -> String {
    if width_without_escapes(text) <= columns {
        return text.to_owned();
    }
    let mut used = 0;
    let mut clipped = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            clipped.push(c);
            for c in chars.by_ref() {
                clipped.push(c);
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        let w = char_width(c);
        if used + w + 1 > columns {
            break;
        }
        used += w;
        clipped.push(c);
    }
    clipped.push('…');
    if text.contains('\u{1b}') {
        clipped.push_str("\u{1b}[0m");
    }
    clipped
}

/// 色の制御文字を除いた `text` の列の数。
fn width_without_escapes(text: &str) -> usize {
    let mut columns = 0;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            columns += char_width(c);
        }
    }
    columns
}

/// `text` の後ろに、`columns` 列になるまで空白を足す。
pub fn pad(text: &str, columns: usize) -> String {
    let mut padded = text.to_owned();
    padded.push_str(&" ".repeat(columns.saturating_sub(width(text))));
    padded
}

/// 集計に出す実行の時間。1秒未満はミリ秒、1分未満は秒、それ以上は分と秒。
pub fn duration_text(duration: Duration) -> String {
    let secs = duration.as_secs_f64();
    if secs < 1.0 {
        format!("{:.1} ms", secs * 1000.0)
    } else if secs < 60.0 {
        format!("{secs:.1} s")
    } else {
        let whole = duration.as_secs();
        format!("{}m {}s", whole / 60, whole % 60)
    }
}

/// 実行中の表示に出す、短い時間。1分未満は `2.4s`、それ以上は `3m05s`。
pub fn short_duration(duration: Duration) -> String {
    let secs = duration.as_secs_f64();
    if secs < 60.0 {
        format!("{secs:.1}s")
    } else {
        let whole = duration.as_secs();
        format!("{}m{:02}s", whole / 60, whole % 60)
    }
}

/// 残り時間の目安。1分未満は秒(切り上げ)、それ以上は分(切り上げ)。
pub fn remaining_text(duration: Duration) -> String {
    let secs = duration.as_secs_f64().ceil();
    if secs < 60.0 {
        format!("ETA {secs:.0}s")
    } else {
        format!("ETA {:.0}m", (secs / 60.0).ceil())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_paint_leaves_the_text_as_it_is() {
        assert_eq!(Paint { color: false }.red_bold("failed"), "failed");
        assert_eq!(Paint { color: true }.red("x"), "\u{1b}[31mx\u{1b}[0m");
    }

    #[test]
    fn wide_characters_take_two_columns() {
        assert_eq!(width("ab"), 2);
        assert_eq!(width("失敗 1"), 6);
        assert_eq!(pad("件", 4), "件  ");
    }

    #[test]
    fn clip_cuts_by_columns_keeps_colours_and_marks_the_cut() {
        assert_eq!(clip("abcdef", 6), "abcdef");
        assert_eq!(clip("abcdef", 4), "abc…");
        assert_eq!(clip("ワーカー 10", 6), "ワー…");
        let red = Paint { color: true }.red("abcdef");
        assert_eq!(clip(&red, 4), "\u{1b}[31mabc…\u{1b}[0m");
    }

    #[test]
    fn durations_switch_units_at_a_second_and_a_minute() {
        assert_eq!(duration_text(Duration::from_micros(87_300)), "87.3 ms");
        assert_eq!(duration_text(Duration::from_millis(5_100)), "5.1 s");
        assert_eq!(duration_text(Duration::from_secs(134)), "2m 14s");
        assert_eq!(short_duration(Duration::from_millis(2_400)), "2.4s");
        assert_eq!(short_duration(Duration::from_secs(65)), "1m05s");
        assert_eq!(remaining_text(Duration::from_millis(2_100)), "ETA 3s");
        assert_eq!(remaining_text(Duration::from_secs(61)), "ETA 2m");
    }
}
