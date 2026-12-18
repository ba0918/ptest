<?php
use function Ptest\{assert_eq, cleanup, process_headers};

final class Page
{
    private $socket;

    public function __construct()
    {
        $this->socket = stream_socket_client('unix://'.getenv('POC_SOCKET'), $errno, $reason, 3);
        if (!$this->socket) {
            throw new RuntimeException($reason);
        }
        stream_set_timeout($this->socket, 8);
        cleanup(function () {
            try {
                if (!feof($this->socket)) $this->command('close');
            } finally {
                fclose($this->socket);
            }
        });
    }

    public function visit(string $path): void { $this->command('visit', $path); }
    public function fill(string $label, string $value): void { $this->command('fill', $label, $value); }
    public function click(string $button): void { $this->command('click', $button); }
    public function path(): string { return $this->command('path'); }

    public function expectText(string $selector, string $expected): void
    {
        $actual = $this->command('text', $selector);
        if ($actual !== $expected) $this->report();
        assert_eq($expected, $actual);
    }

    private function report(): void
    {
        if (getenv('POC_DIAGNOSTICS') === '1') {
            echo json_encode($this->command('diagnose'), JSON_UNESCAPED_UNICODE)."\n";
        }
    }

    private function command(string $op, string ...$args): mixed
    {
        fwrite($this->socket, json_encode([$op, ...$args], JSON_THROW_ON_ERROR)."\n");
        while (($line = fgets($this->socket)) !== false) {
            $event = json_decode($line, true, flags: JSON_THROW_ON_ERROR);
            if (isset($event['request'])) {
                fwrite($this->socket, json_encode(process_headers(), JSON_THROW_ON_ERROR)."\n");
                continue;
            }
            if (isset($event['error'])) {
                if (!in_array($op, ['diagnose','close'], true)) $this->report();
                throw new RuntimeException($event['error']);
            }
            return $event['value'] ?? null;
        }
        throw new RuntimeException("Browser connection lost during $op");
    }
}
