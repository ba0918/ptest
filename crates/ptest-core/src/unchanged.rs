//! 読んだパスが、その後に変わっていないかを、読み直さずに確かめる。何を「変わっていない」とするかは、ここだけで決める。

use std::ffi::OsStr;
use std::fs::{self, Metadata};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::xxh64::xxh64;

/// パス1つを見たときの状態。読む前に見ておき、後でもう1度見て比べる。
#[derive(Debug, Clone, Copy)]
pub struct Look {
    /// 調べられなければ `None`。
    state: Option<[u64; 7]>,
    pub trust: Trust,
}

impl Look {
    /// リンクは、リンクの先を見る。
    pub fn at(path: &Path) -> Look {
        let looked = SystemTime::now();
        Look::of(fs::metadata(path).ok().as_ref(), looked)
    }

    /// `looked` より後に調べた `metadata` から。
    pub fn of(metadata: Option<&Metadata>, looked: SystemTime) -> Look {
        let Some(meta) = metadata else {
            return Look {
                state: None,
                trust: Trust::Always,
            };
        };
        let changed = SystemTime::UNIX_EPOCH
            + Duration::new(
                u64::try_from(meta.ctime()).unwrap_or(0),
                u32::try_from(meta.ctime_nsec()).unwrap_or(0),
            );
        Look {
            state: Some([
                meta.len(),
                meta.ino(),
                meta.dev(),
                meta.mtime().cast_unsigned(),
                meta.mtime_nsec().cast_unsigned(),
                meta.ctime().cast_unsigned(),
                meta.ctime_nsec().cast_unsigned(),
            ]),
            trust: Trust::of(changed, looked),
        }
    }

    pub fn exists(&self) -> bool {
        self.state.is_some()
    }

    /// 状態を表すバイト列。調べられなければ `None`。
    pub fn bytes(&self) -> Option<[[u8; 8]; 7]> {
        self.state.map(|state| state.map(u64::to_le_bytes))
    }

    /// [`Paths::place`] が `place` のディレクトリの直下の `name` が、この状態であることのハッシュ。
    pub fn of_entry(&self, place: u64, name: &OsStr) -> u64 {
        let state = self.bytes();
        let state = state
            .as_ref()
            .map_or(&[1][..], |state| state.as_flattened());
        xxh64(&[&place.to_le_bytes(), name.as_encoded_bytes(), &[0], state].concat())
    }

    /// 見てから今まで、`path` が変わっていないと言えるか。
    pub fn still(&self, path: &Path) -> bool {
        self.trust != Trust::Never && self.still_as(&Look::at(path))
    }

    /// `self` の後に同じパスを見た `now` まで、変わっていないと言えるか。
    pub fn still_as(&self, now: &Look) -> bool {
        self.state == now.state && self.trust.holds()
    }
}

/// 後でまた同じ状態に見えたら、間に変わっていないと言えるか。
///
/// 中身や項目が変わると、その時点の時計の時刻が ctime に入る(mtime は好きな時刻にできるので、使わない)。
/// だから、見た ctime と違う時刻に変われば、違う状態になる。同じ時刻になり得るのは、時計が ctime の近くにある
/// ときだけである。ctime が先の時刻でも(時計を戻したときなど)、時計がそこに近づくまでは同じにならない。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trust {
    Never,
    /// この時刻になるまで。
    Until(SystemTime),
    Always,
}

impl Trust {
    /// 時計の刻みは数ミリ秒あるので、これより近い時刻は、同じ時刻になり得るとみなす。
    const NEAR: Duration = Duration::from_millis(100);

    /// `looked` に見たときに、最後の変更が `changed` だったもの。
    fn of(changed: SystemTime, looked: SystemTime) -> Trust {
        if looked
            .duration_since(changed)
            .is_ok_and(|age| age > Trust::NEAR)
        {
            return Trust::Always;
        }
        match changed.checked_sub(Trust::NEAR) {
            Some(until) if until > looked => Trust::Until(until),
            _ => Trust::Never,
        }
    }

    /// 2回目に見た後の今も、そう言えるか。
    pub fn holds(self) -> bool {
        match self {
            Trust::Never => false,
            Trust::Until(until) => SystemTime::now() < until,
            Trust::Always => true,
        }
    }
}

/// パスの集まりをまとめたもの。足した順番で変わらない。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Paths {
    /// 1つずつのハッシュの和。
    sum: u64,
    count: u64,
}

impl Paths {
    pub fn add(&mut self, path: &Path) {
        let (place, name) = Paths::split(path);
        self.add_in(place, name);
    }

    /// [`Paths::place`] が `place` のディレクトリの直下の、`name`。
    pub fn add_in(&mut self, place: u64, name: &OsStr) {
        let key = [&place.to_le_bytes(), name.as_encoded_bytes()].concat();
        self.sum = self.sum.wrapping_add(xxh64(&key));
        self.count += 1;
    }

    pub(crate) fn split(path: &Path) -> (u64, &OsStr) {
        let dir = path.parent().unwrap_or(path);
        (Paths::place(dir), path.file_name().unwrap_or_default())
    }

    pub fn place(dir: &Path) -> u64 {
        xxh64(dir.as_os_str().as_encoded_bytes())
    }

    /// 両方のパスを集めたもの。
    #[must_use]
    pub fn and(self, other: Paths) -> Paths {
        Paths {
            sum: self.sum.wrapping_add(other.sum),
            count: self.count + other.count,
        }
    }
}

impl<'p> FromIterator<&'p PathBuf> for Paths {
    fn from_iter<I: IntoIterator<Item = &'p PathBuf>>(paths: I) -> Paths {
        let mut all = Paths::default();
        for path in paths {
            all.add(path);
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_is_trusted_to_show_only_while_the_clock_is_away_from_the_last_one() {
        let clock = SystemTime::now();
        let ms = Duration::from_millis;
        let hour = Duration::from_secs(3600);
        // 時刻の刻みの中で続けて変わると、同じ時刻になる
        for changed in [clock, clock - ms(50), clock + ms(50)] {
            assert_eq!(Trust::of(changed, clock), Trust::Never);
        }
        assert_eq!(Trust::of(clock - ms(200), clock), Trust::Always);
        // 先の時刻なら、時計がそこに近づくまで
        assert!(Trust::of(clock + hour, clock).holds());
        assert!(!Trust::of(clock - ms(10), clock - hour).holds());
        assert!(!Trust::of(clock + ms(50), clock - hour).holds());
    }

    #[test]
    fn a_path_dated_in_the_future_is_unchanged_until_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let date = || {
            let tomorrow = SystemTime::now() + Duration::from_secs(86400);
            let dir = fs::File::open(path).unwrap();
            dir.set_modified(tomorrow).unwrap();
        };
        date();
        assert!(!Look::at(path).still(path));
        std::thread::sleep(Duration::from_millis(150));
        let look = Look::at(path);
        assert!(look.still(path));

        fs::write(path.join("new"), "").unwrap();
        date();

        assert!(!look.still(path));
    }

    #[test]
    fn a_path_that_was_missing_is_unchanged_until_it_appears() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("later");
        let look = Look::at(&path);
        assert!(look.still(&path));

        fs::create_dir(&path).unwrap();

        assert!(!look.still(&path));
    }
}
