<?php

declare(strict_types=1);

/**
 * 検査のテストが、常駐のサーバーにリクエストを1つ送るためのもの。プロジェクトのルートに置く。サーバーの場所は、
 * 同じディレクトリの `server-url` に書く: `http://...` なら `php -S` に HTTP で、`unix://...` なら php-fpm に
 * FastCGI で(Web サーバーを通さずに)送る。どちらも、応答が終わったらすぐ返り、サーバーがその後の処理を終えるのを
 * 待たない。
 */

namespace Client;

/** 応答の本文。 */
function call(string $path, array $headers): string
{
    return explode("\r\n\r\n", raw($path, $headers), 2)[1] ?? '';
}

/** 応答の全体(ヘッダーと本文。`php -S` では始めにステータスの行が付く)。 */
function raw(string $path, array $headers): string
{
    $url = trim((string) file_get_contents(__DIR__ . '/server-url'));
    return str_starts_with($url, 'unix://') ? fastcgi($url, $path, $headers) : http($url, $path, $headers);
}

function connect(string $address): mixed
{
    $stream = stream_socket_client($address, $code, $message, 10);
    if ($stream === false) {
        throw new \RuntimeException("cannot connect to {$address}: {$message}");
    }
    return $stream;
}

/** `Content-Length` があればその長さまで、無ければサーバーが接続を閉じるまで読む。 */
function http(string $url, string $path, array $headers): string
{
    $address = substr($url, strlen('http://'));
    $stream = connect("tcp://{$address}");
    $request = "GET {$path} HTTP/1.1\r\nHost: {$address}\r\nConnection: close\r\n";
    foreach ($headers as $name => $value) {
        $request .= "{$name}: {$value}\r\n";
    }
    fwrite($stream, "{$request}\r\n");
    $head = '';
    while (!str_ends_with($head, "\r\n\r\n") && ($line = fgets($stream)) !== false) {
        $head .= $line;
    }
    $length = preg_match('/^Content-Length: (\d+)/mi', $head, $found) === 1 ? (int) $found[1] : null;
    return $head . stream_get_contents($stream, $length);
}

/** `END_REQUEST` を受け取るまで読む。php-fpm は、`fastcgi_finish_request()` でも `END_REQUEST` を送る。 */
function fastcgi(string $url, string $path, array $headers): string
{
    $record = static fn(int $type, string $body): string => pack('CCnnCC', 1, $type, 1, strlen($body), 0, 0) . $body;
    $size = static fn(string $text): string => strlen($text) < 128 ? chr(strlen($text)) : pack('N', strlen($text) | 0x80000000);
    $query = (string) parse_url($path, PHP_URL_QUERY);
    $values = [
        'SCRIPT_FILENAME' => __DIR__ . '/public/index.php',
        'REQUEST_METHOD' => 'GET',
        'REQUEST_URI' => $path,
        'QUERY_STRING' => $query,
        'SERVER_PROTOCOL' => 'HTTP/1.1',
    ];
    foreach ($headers as $name => $value) {
        $values['HTTP_' . strtoupper(strtr($name, '-', '_'))] = $value;
    }
    $params = '';
    foreach ($values as $name => $value) {
        $params .= $size($name) . $size($value) . $name . $value;
    }
    $stream = connect($url);
    fwrite($stream, $record(1, pack('nCx5', 1, 0)) . $record(4, $params) . $record(4, '') . $record(5, ''));
    $response = '';
    while (strlen($header = (string) stream_get_contents($stream, 8)) === 8) {
        ['type' => $type, 'length' => $length, 'padding' => $padding] = unpack('Cversion/Ctype/nid/nlength/Cpadding', $header);
        $body = $length + $padding > 0 ? substr((string) stream_get_contents($stream, $length + $padding), 0, $length) : '';
        if ($type === 6) {
            $response .= $body;
        } elseif ($type === 3) {
            break;
        }
    }
    return $response;
}
