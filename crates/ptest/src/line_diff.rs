//! 2つの行の並びの差分(Myers の O(ND) の方法を、中央の snake で分割して、使うメモリを行の数に比例させたもの)。
//! 違う行の数の 2 乗のメモリを使わない。

use std::ops::Range;

/// 差分の1行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// 両方にある行(期待した値の側の位置)。
    Same(usize),
    /// 期待した値の側にだけある行。
    Removed(usize),
    /// 実際の値の側にだけある行。
    Added(usize),
}

/// `a` を `b` にする、行の数が最小の差分。違う行が続く所では、`Removed` をまとめて先に、`Added` をその後に
/// 並べる。
pub fn diff<T: PartialEq>(a: &[T], b: &[T]) -> Vec<Op> {
    let max = a.len() + b.len() + 2;
    let mut differ = Differ {
        a,
        b,
        forward: vec![0; 2 * max + 1],
        backward: vec![0; 2 * max + 1],
        ops: Vec::with_capacity(a.len().max(b.len())),
    };
    differ.conquer(0..a.len(), 0..b.len());
    group(differ.ops)
}

/// 違う行が続く所を、`Removed` が先、`Added` が後になるように並べ直す。
fn group(ops: Vec<Op>) -> Vec<Op> {
    let mut out = Vec::with_capacity(ops.len());
    let mut added = Vec::new();
    for op in ops {
        match op {
            Op::Same(_) => {
                out.append(&mut added);
                out.push(op);
            }
            Op::Removed(_) => out.push(op),
            Op::Added(_) => added.push(op),
        }
    }
    out.append(&mut added);
    out
}

/// 差分を作る途中の状態。`forward` と `backward` は、中央の snake を探すときの、対角線ごとの到達点。
struct Differ<'s, T> {
    a: &'s [T],
    b: &'s [T],
    forward: Vec<isize>,
    backward: Vec<isize>,
    ops: Vec<Op>,
}

impl<T: PartialEq> Differ<'_, T> {
    /// `a[xs]` と `b[ys]` の差分を `ops` に足す。
    fn conquer(&mut self, xs: Range<usize>, ys: Range<usize>) {
        let (a, b) = (self.a, self.b);
        let (mut a0, mut a1, mut b0, mut b1) = (xs.start, xs.end, ys.start, ys.end);
        // 先頭と末尾の同じ行を除く
        while a0 < a1 && b0 < b1 && a[a0] == b[b0] {
            self.ops.push(Op::Same(a0));
            a0 += 1;
            b0 += 1;
        }
        let mut suffix = 0;
        while a0 < a1 && b0 < b1 && a[a1 - 1] == b[b1 - 1] {
            a1 -= 1;
            b1 -= 1;
            suffix += 1;
        }
        if a0 == a1 {
            self.ops.extend((b0..b1).map(Op::Added));
        } else if b0 == b1 {
            self.ops.extend((a0..a1).map(Op::Removed));
        } else {
            let (x0, y0, x1, y1) = middle_snake(
                &a[a0..a1],
                &b[b0..b1],
                &mut self.forward,
                &mut self.backward,
            );
            if (x0, y0) == (0, 0) && (x1, y1) == (a1 - a0, b1 - b0) {
                // 分割が進まない(起きないはずの形)。全て違う行にする
                self.ops.extend((a0..a1).map(Op::Removed));
                self.ops.extend((b0..b1).map(Op::Added));
            } else {
                self.conquer(a0..a0 + x0, b0..b0 + y0);
                self.ops.extend((a0 + x0..a0 + x1).map(Op::Same));
                self.conquer(a0 + x1..a1, b0 + y1..b1);
            }
        }
        self.ops.extend((a1..a1 + suffix).map(Op::Same));
    }
}

/// 最短の差分の中央にある、同じ行の続き(snake)の始まりと終わり。`a` と `b` は空でなく、最初の行どうしも
/// 最後の行どうしも違う。
fn middle_snake<T: PartialEq>(
    a: &[T],
    b: &[T],
    forward: &mut [isize],
    backward: &mut [isize],
) -> (usize, usize, usize, usize) {
    let n = a.len() as isize;
    let m = b.len() as isize;
    let delta = n - m;
    let odd = delta % 2 != 0;
    let offset = n + m + 2;
    let at = |k: isize| (k + offset) as usize;
    forward[at(1)] = 0;
    backward[at(1)] = 0;
    for d in 0..=(n + m + 1) / 2 {
        let mut k = -d;
        while k <= d {
            let mut x = if k == -d || (k != d && forward[at(k - 1)] < forward[at(k + 1)]) {
                forward[at(k + 1)]
            } else {
                forward[at(k - 1)] + 1
            };
            let mut y = x - k;
            let (sx, sy) = (x, y);
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            forward[at(k)] = x;
            let other = delta - k;
            if odd && (-(d - 1)..=d - 1).contains(&other) && x + backward[at(other)] >= n {
                return (sx as usize, sy as usize, x as usize, y as usize);
            }
            k += 2;
        }
        let mut k = -d;
        while k <= d {
            let mut x = if k == -d || (k != d && backward[at(k - 1)] < backward[at(k + 1)]) {
                backward[at(k + 1)]
            } else {
                backward[at(k - 1)] + 1
            };
            let mut y = x - k;
            let (sx, sy) = (x, y);
            while x < n && y < m && a[(n - x - 1) as usize] == b[(m - y - 1) as usize] {
                x += 1;
                y += 1;
            }
            backward[at(k)] = x;
            let other = delta - k;
            if !odd && (-d..=d).contains(&other) && x + forward[at(other)] >= n {
                return (
                    (n - x) as usize,
                    (m - y) as usize,
                    (n - sx) as usize,
                    (m - sy) as usize,
                );
            }
            k += 2;
        }
    }
    unreachable!("最短の差分の長さは n + m を超えない")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 最長の共通部分列の長さ(小さい入力の確かめ用)。
    fn lcs(a: &[u8], b: &[u8]) -> usize {
        let mut table = vec![vec![0; b.len() + 1]; a.len() + 1];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                table[i][j] = if a[i] == b[j] {
                    table[i + 1][j + 1] + 1
                } else {
                    table[i + 1][j].max(table[i][j + 1])
                };
            }
        }
        table[0][0]
    }

    /// 差分が `a` と `b` を順にたどり、同じ行は本当に同じで、違う行の数が最小か。
    fn check(a: &[u8], b: &[u8]) {
        let ops = diff(a, b);
        let (mut i, mut j) = (0, 0);
        let mut changes = 0;
        let mut previous_added = false;
        for op in &ops {
            match *op {
                Op::Same(x) => {
                    assert_eq!((x, a[x]), (i, b[j]), "{a:?} {b:?} {ops:?}");
                    i += 1;
                    j += 1;
                    previous_added = false;
                }
                Op::Removed(x) => {
                    assert_eq!(x, i, "{a:?} {b:?} {ops:?}");
                    assert!(!previous_added, "Removed が Added の後にある: {ops:?}");
                    i += 1;
                    changes += 1;
                }
                Op::Added(y) => {
                    assert_eq!(y, j, "{a:?} {b:?} {ops:?}");
                    j += 1;
                    changes += 1;
                    previous_added = true;
                }
            }
        }
        assert_eq!((i, j), (a.len(), b.len()), "{a:?} {b:?} {ops:?}");
        assert_eq!(
            changes,
            a.len() + b.len() - 2 * lcs(a, b),
            "{a:?} {b:?} {ops:?}"
        );
    }

    #[test]
    fn diff_of_small_cases_is_a_shortest_edit_script() {
        check(b"", b"");
        check(b"abc", b"abc");
        check(b"abc", b"");
        check(b"", b"abc");
        check(b"abcd", b"abd");
        check(b"abcabba", b"cbabac");
        check(b"x", b"y");
        check(b"xy", b"z");
    }

    #[test]
    fn diff_of_random_cases_is_a_shortest_edit_script() {
        // 線形合同法の乱数で、小さいアルファベットの並びを作る
        let mut state: u64 = 12345;
        let mut next = move |bound: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % bound
        };
        for _ in 0..3000 {
            let a: Vec<u8> = (0..next(12)).map(|_| b'a' + next(3) as u8).collect();
            let b: Vec<u8> = (0..next(12)).map(|_| b'a' + next(3) as u8).collect();
            check(&a, &b);
        }
    }

    #[test]
    fn changed_lines_are_grouped_removed_first() {
        let ops = diff(&["a", "1", "2", "z"], &["a", "x", "y", "z"]);
        assert_eq!(
            ops,
            vec![
                Op::Same(0),
                Op::Removed(1),
                Op::Removed(2),
                Op::Added(1),
                Op::Added(2),
                Op::Same(3),
            ]
        );
    }

    #[test]
    fn diff_of_long_inputs_that_differ_everywhere_finishes() {
        let a: Vec<String> = (0..1000).map(|i| format!("a{i}")).collect();
        let b: Vec<String> = (0..1000).map(|i| format!("b{i}")).collect();
        assert_eq!(diff(&a, &b).len(), 2000);
    }
}
