<?php
use Ptest\Test;
use function Ptest\{assert_eq, process_headers};

#[Test]
function quote(): void
{
    $socket = stream_socket_client('unix://'.getenv('QUOTE_SOCKET'));
    stream_set_timeout($socket, 10);
    try {
        while (($line = fgets($socket)) !== false) {
            $message = json_decode($line, true, flags: JSON_THROW_ON_ERROR);
            if (isset($message['request'])) {
                fwrite($socket, json_encode(process_headers(), JSON_THROW_ON_ERROR)."\n");
                continue;
            }
            echo $line;
            assert_eq(getenv('EXPECTED_QUOTE'), $message['actual']);
            return;
        }
        throw new RuntimeException('Missing browser result');
    } finally {
        fclose($socket);
    }
}
