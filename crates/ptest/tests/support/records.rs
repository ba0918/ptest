//! 別のプロセスの記録の書き出しを、拡張を通さずに作る補助。書き出しの形を知るのは、検査ではここだけにする。

/// テストに足す PHP の関数 `forge_record($name, $tag, $map, $version, $sapi)`。値 `$tag`(`process_headers()` の
/// ヘッダーの値。`ptest mutate` では ID の後ろに合言葉が付く)の ID で、キーの無い記録を `.ptest/share/<$name>/` に書く。`$map` と `$version` を
/// 省くと、今の対応表の識別子と、読み込んだ拡張のバージョンにする。`$sapi` を null にした記録は、0.2.1 までの拡張と
/// 同じく `sapi` の行を持たず、合言葉も ID の一部にする。
pub const FORGE: &str = r#"
function forge_record(string $name, string $tag, ?string $map = null, ?string $version = null, ?string $sapi = 'cli-server'): void
{
    $id = explode(',', $tag)[0];
    if ($sapi !== null) {
        $id = implode('-', array_slice(explode('-', $id), 0, 4));
    }
    $dir = getcwd() . "/.ptest/share/{$name}";
    $map ??= hash('xxh64', (string) file_get_contents("{$dir}/map"));
    $sapi = $sapi === null ? '' : "sapi {$sapi}\n";
    $version ??= (string) phpversion('ptest');
    file_put_contents(
        "{$dir}/{$id}.1.1.out",
        "ptest-out-1\nid {$id}\nmap {$map}\nversion {$version}\n{$sapi}workers 1\noperators \nexecuted 0\nkeys 0\n"
    );
}
"#;
