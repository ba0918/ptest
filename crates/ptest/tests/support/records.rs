//! 別のプロセスの記録の書き出しを、拡張を通さずに作る補助。書き出しの形を知るのは、検査ではここだけにする。

/// テストに足す PHP の関数 `forge_record($name, $tag, $map, $version)`。値 `$tag`(`process_headers()` の値か、
/// `php_args()` の最後の要素 `ptest.tag=…`)の ID で、キーの無い記録を `.ptest/share/<$name>/` に書く。`$map` と `$version` を
/// 省くと、今の対応表の識別子と、読み込んだ拡張のバージョンにする。
pub const FORGE: &str = r#"
function forge_record(string $name, string $tag, ?string $map = null, ?string $version = null): void
{
    $id = explode(',', str_replace('ptest.tag=', '', $tag))[0];
    $dir = getcwd() . "/.ptest/share/{$name}";
    $map ??= hash('xxh64', (string) file_get_contents("{$dir}/map"));
    $version ??= (string) phpversion('ptest');
    file_put_contents(
        "{$dir}/{$id}.1.1.out",
        "ptest-out-1\nid {$id}\nmap {$map}\nversion {$version}\nworkers 1\noperators \nexecuted 0\nkeys 0\n"
    );
}
"#;
