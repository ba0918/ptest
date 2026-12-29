//! XXH64(シードは 0)。ptest の拡張が、元のファイルと計装済みコードが本体の計装したときと同じかを確かめるのに
//! 使うハッシュで、php の `hash('xxh64', ...)` と同じ値になる。

const P1: u64 = 0x9E37_79B1_85EB_CA87;
const P2: u64 = 0xC2B2_AE3D_27D4_EB4F;
const P3: u64 = 0x1656_67B1_9E37_79F9;
const P4: u64 = 0x85EB_CA77_C2B2_AE63;
const P5: u64 = 0x27D4_EB2F_1656_67C5;

/// `bytes` の XXH64。
pub fn xxh64(bytes: &[u8]) -> u64 {
    let (stripes, rest) = bytes.as_chunks::<32>();
    finish(mixed(SEED, stripes), rest, bytes.len() as u64)
}

/// 前から順に渡すバイト列の XXH64。全てを一度にメモリに置けないときに使う。
pub struct Stream {
    acc: [u64; 4],
    /// まだ混ぜていない、32 バイトに満たない終わり。
    rest: Vec<u8>,
    length: u64,
}

impl Default for Stream {
    fn default() -> Stream {
        Stream {
            acc: SEED,
            rest: Vec::new(),
            length: 0,
        }
    }
}

impl Stream {
    pub fn update(&mut self, mut bytes: &[u8]) {
        self.length += bytes.len() as u64;
        if !self.rest.is_empty() {
            let (head, tail) = bytes.split_at(bytes.len().min(32 - self.rest.len()));
            self.rest.extend_from_slice(head);
            bytes = tail;
            let (stripes, _) = self.rest.as_chunks::<32>();
            if stripes.is_empty() {
                return;
            }
            self.acc = mixed(self.acc, stripes);
            self.rest.clear();
        }
        let (stripes, rest) = bytes.as_chunks::<32>();
        self.acc = mixed(self.acc, stripes);
        self.rest.extend_from_slice(rest);
    }

    /// これまでに渡したもの全体の XXH64。
    pub fn finish(&self) -> u64 {
        finish(self.acc, &self.rest, self.length)
    }
}

const SEED: [u64; 4] = [P1.wrapping_add(P2), P2, 0, 0u64.wrapping_sub(P1)];

fn mixed(mut acc: [u64; 4], stripes: &[[u8; 32]]) -> [u64; 4] {
    for stripe in stripes {
        let (words, _) = stripe.as_chunks::<8>();
        for (lane, word) in acc.iter_mut().zip(words) {
            *lane = round(*lane, u64::from_le_bytes(*word));
        }
    }
    acc
}

/// 32 バイトずつ混ぜた `acc` と、残り `rest` から求める。`length` は全体の長さ。
fn finish(acc: [u64; 4], mut rest: &[u8], length: u64) -> u64 {
    let mut hash = if length >= 32 {
        let mut hash = acc[0]
            .rotate_left(1)
            .wrapping_add(acc[1].rotate_left(7))
            .wrapping_add(acc[2].rotate_left(12))
            .wrapping_add(acc[3].rotate_left(18));
        for lane in acc {
            hash = (hash ^ round(0, lane)).wrapping_mul(P1).wrapping_add(P4);
        }
        hash
    } else {
        P5
    };
    hash = hash.wrapping_add(length);
    while let Some((word, tail)) = rest.split_first_chunk::<8>() {
        hash ^= round(0, u64::from_le_bytes(*word));
        hash = hash.rotate_left(27).wrapping_mul(P1).wrapping_add(P4);
        rest = tail;
    }
    if let Some((word, tail)) = rest.split_first_chunk::<4>() {
        hash ^= u64::from(u32::from_le_bytes(*word)).wrapping_mul(P1);
        hash = hash.rotate_left(23).wrapping_mul(P2).wrapping_add(P3);
        rest = tail;
    }
    for &byte in rest {
        hash ^= u64::from(byte).wrapping_mul(P5);
        hash = hash.rotate_left(11).wrapping_mul(P1);
    }
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(P2);
    hash ^= hash >> 29;
    hash = hash.wrapping_mul(P3);
    hash ^ (hash >> 32)
}

fn round(acc: u64, input: u64) -> u64 {
    acc.wrapping_add(input.wrapping_mul(P2))
        .rotate_left(31)
        .wrapping_mul(P1)
}

/// 対応表に書く形(php の `hash('xxh64', ...)` と同じ、16 桁の小文字の 16 進数)。
pub fn hex(hash: u64) -> String {
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn known_values_are_those_of_the_reference() {
        assert_eq!(hex(xxh64(b"")), "ef46db3751d8e999");
        assert_eq!(hex(xxh64(b"abc")), "44bc2cf5ad770999");
    }

    /// 長さが 0 から 70 と、100、1000 のバイト列(どの長さでも、32 バイトごとの処理、8 バイト、4 バイト、
    /// 1 バイトの残りの組み合わせが変わる)。
    fn samples() -> Vec<Vec<u8>> {
        (0..=70)
            .chain([100, 1000])
            .map(|len: usize| {
                (0..len)
                    .map(|i| u8::try_from((i * 31 + len * 7) % 256).unwrap())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn values_are_those_of_php_for_every_length_of_the_remainder() {
        let script = "while (($line = fgets(STDIN)) !== false) { echo hash('xxh64', hex2bin(trim($line))), \"\\n\"; }";
        let input: String = samples()
            .iter()
            .map(|s| s.iter().map(|b| format!("{b:02x}")).collect::<String>() + "\n")
            .collect();
        let mut child = Command::new("php")
            .args(["-n", "-r", script])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), input.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        let expected: Vec<String> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();

        let actual: Vec<String> = samples().iter().map(|s| hex(xxh64(s))).collect();

        assert_eq!(actual, expected);
    }
}
