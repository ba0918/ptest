//! php が報告したパスを、出力に使う形にする。

use std::path::{Path, PathBuf};

use ptest_core::problem::Location;

use crate::protocol::Place;

/// php が報告したパスを、出力に使う形にする。
pub(crate) struct Paths {
    root: PathBuf,
    /// リンクを解決したルート。php はリンクを解決したパスを報告する。
    real_root: Option<PathBuf>,
}

impl Paths {
    pub(crate) fn new(root: &Path) -> Paths {
        Paths {
            root: root.to_path_buf(),
            real_root: std::fs::canonicalize(root).ok(),
        }
    }

    pub(crate) fn display(&self, bytes: &[u8]) -> PathBuf {
        let path = PathBuf::from(bytes_to_os(bytes));
        for root in std::iter::once(&self.root).chain(&self.real_root) {
            if let Ok(relative) = path.strip_prefix(root) {
                return relative.to_path_buf();
            }
        }
        path
    }

    /// php が書いた説明 `text` の中の、プロジェクトの中のファイルの絶対パスを、ルートからの相対パスにする
    /// (fatal error の「previously declared in ...」など)。ルートの後に `/` が続く所だけを置き換える。
    pub(crate) fn relative_in(&self, text: &[u8]) -> Vec<u8> {
        let mut text = text.to_vec();
        for root in std::iter::once(&self.root).chain(&self.real_root) {
            let mut prefix = root.as_os_str().as_encoded_bytes().to_vec();
            prefix.push(b'/');
            text = replace_all(&text, &prefix);
        }
        text
    }

    pub(crate) fn location(&self, place: &Place) -> Location {
        Location {
            file: self.display(&place.file),
            line: place.line,
        }
    }
}

/// `text` の中で、絶対パスの始まりにある `prefix` を取り除く。直前がパスに使われる文字のときは、別の
/// パスの途中(`/var/www/app/` の `/app/`、パスの中にルートの名前がもう一度出る所)なので残す。php が
/// 書くクロージャと匿名クラスの名前の中のパスは、パスの始まりとして扱う。
fn replace_all(text: &[u8], prefix: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let before = &text[..at];
        let starts_a_path = at == 0
            || !is_path_byte(text[at - 1])
            || before.ends_with(b"{closure:")
            || before.ends_with(b"class@anonymous\0");
        if starts_a_path && text[at..].starts_with(prefix) {
            at += prefix.len();
        } else {
            out.push(text[at]);
            at += 1;
        }
    }
    out
}

/// パスの途中に現れる文字か。空白と、パスの前に置かれる記号(括弧、引用符など)以外。ASCII でない文字と
/// `:` はパスの途中とみなす(`:` の後をパスの始まりとするのは、php が書くクロージャの名前
/// `{closure:/abs/file.php:4}` だけ。匿名クラスの名前 `class@anonymous\0/abs/file.php:4$0` も同じく扱う)。
fn is_path_byte(byte: u8) -> bool {
    !byte.is_ascii_whitespace() && !b"()[]{}<>'\"`=,".contains(&byte)
}

fn bytes_to_os(bytes: &[u8]) -> std::ffi::OsString {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::OsStr::from_bytes(bytes).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_paths_inside_the_root_in_a_text_become_relative_and_others_stay() {
        let paths = Paths {
            root: PathBuf::from("/p/root"),
            real_root: Some(PathBuf::from("/real/root")),
        };

        let text =
            paths.relative_in(b"in /p/root/b.php:3 and /real/root/c.php, not /p/rootx/d.php");

        assert_eq!(text, b"in b.php:3 and c.php, not /p/rootx/d.php");
    }

    fn rooted_at(root: &str) -> Paths {
        Paths {
            root: PathBuf::from(root),
            real_root: None,
        }
    }

    #[test]
    fn root_that_appears_again_inside_a_path_is_kept_there() {
        let paths = rooted_at("/p/root");

        let text =
            paths.relative_in(b"(previously declared in /p/root/tests/x/p/root/lib/helper.php:3)");

        assert_eq!(
            text,
            b"(previously declared in tests/x/p/root/lib/helper.php:3)"
        );
    }

    #[test]
    fn root_in_the_middle_of_another_absolute_path_is_kept() {
        let paths = rooted_at("/app");

        let text = paths.relative_in(b"in /var/www/app/x.php and '/app/y.php'");

        assert_eq!(text, b"in /var/www/app/x.php and 'y.php'");
    }

    #[test]
    fn root_right_after_a_colon_starts_a_path_as_in_a_closure_name() {
        let paths = rooted_at("/p/root");

        let text =
            paths.relative_in(b"Too few arguments to function {closure:/p/root/tests/a.php:4}()");

        assert_eq!(
            text,
            b"Too few arguments to function {closure:tests/a.php:4}()"
        );
    }

    #[test]
    fn root_after_a_multibyte_directory_name_or_in_a_sibling_directory_is_kept() {
        let paths = rooted_at("/p/root");

        let text = paths.relative_in("in /データ/p/root/x.php and /p/root2/y.php".as_bytes());

        assert_eq!(
            text,
            "in /データ/p/root/x.php and /p/root2/y.php".as_bytes()
        );
    }

    #[test]
    fn root_after_a_colon_other_than_that_of_a_closure_name_is_kept() {
        let paths = rooted_at("/p/root");

        for text in [
            "user@host:/p/root/x.php",
            "http://localhost:/p/root/x",
            "file:/p/root/x.php",
            "C:/p/root/x",
            "12:/p/root/x",
            "PATH=/usr/bin:/p/root/bin",
            "Foo::/p/root/x",
        ] {
            assert_eq!(
                paths.relative_in(text.as_bytes()),
                text.as_bytes(),
                "{text}"
            );
        }
    }

    #[test]
    fn root_right_after_the_nul_of_an_anonymous_class_name_starts_a_path() {
        let paths = rooted_at("/p/root");

        let text = paths.relative_in(b"class@anonymous\0/p/root/tests/x.php:5$1::go");

        assert_eq!(text, b"class@anonymous\0tests/x.php:5$1::go");
        assert_eq!(paths.relative_in(b"x\0/p/root/y.php"), b"x\0/p/root/y.php");
    }
}
