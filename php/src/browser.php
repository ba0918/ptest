<?php

declare(strict_types=1);

namespace Ptest;

use Ptest\Internal\Processes;
use Ptest\Internal\Runtime;
use Ptest\Internal\Worker;

function browser(): BrowserPage
{
    return BrowserPage::current();
}

final class BrowserPage
{
    private static ?self $page = null;

    /** @param resource $connection */
    private function __construct(private $connection) {}

    public static function current(): self
    {
        Runtime::inTest('Ptest\browser()');
        if (self::$page !== null) {
            return self::$page;
        }
        $path = getenv('PTEST_BROWSER_SOCKET');
        if (!$path) {
            throw new \LogicException('Ptest\browser() requires a test in browser.directory');
        }
        $socket = @stream_socket_client('unix://' . $path, timeout: 5);
        if (!$socket) {
            Worker::processAbort(['type' => 'unrecoverable', 'message' => 'Cannot connect to the browser adapter']);
        }
        stream_set_timeout($socket, -1);
        return self::$page = new self($socket);
    }

    public function visit(string $path): void { $this->step('visit', $path); }
    public function select(string $label, string $value): void { $this->step('select', $label, $value); }
    public function fill(string $label, string $value): void { $this->step('fill', $label, $value); }
    public function click(string $name): void { $this->step('click', $name); }

    public function expectText(string $selector, string $expected): void
    {
        Runtime::countAssertion();
        $this->step('expectText', $selector, $expected);
    }

    public function expectPath(string $expected): void
    {
        Runtime::countAssertion();
        $this->step('expectPath', $expected, $expected);
    }

    private function step(string $op, string $target, ?string $value = null): void
    {
        if (self::$page !== $this) {
            throw new \LogicException('Browser page belongs to a finished test');
        }
        $reply = $this->request(compact('op', 'target', 'value'));
        if (isset($reply['failed'])) {
            $message = "{$op}({$target}) failed";
            if ($op === 'expectText' || $op === 'expectPath') {
                Runtime::failAssertion($message, $value, $reply['actual'] ?? 'null');
            }
            throw new \RuntimeException($message);
        }
    }

    private function request(array $message): array
    {
        $message['id'] = getenv('PTEST_BROWSER_ID');
        $message['run'] = Processes::browserRun();
        $line = json_encode($message, JSON_THROW_ON_ERROR) . "\n";
        $reply = null;
        $offset = 0;
        while ($offset < strlen($line)) {
            $written = @fwrite($this->connection, substr($line, $offset));
            if (!$written) {
                break;
            }
            $offset += $written;
        }
        if ($offset === strlen($line)) {
            $reply = json_decode((string) @fgets($this->connection), true);
        }
        if (!is_array($reply) || isset($reply['error'])) {
            Worker::processAbort(['type' => 'unrecoverable', 'message' => $reply['error'] ?? 'Browser adapter disconnected']);
        }
        return $reply;
    }

    public static function captureFailure(): void
    {
        self::$page?->request(['op' => 'capture']);
    }

    public static function finish(array &$outcome): void
    {
        $page = self::$page;
        if ($page === null) {
            return;
        }
        self::$page = null;
        $reply = $page->request(['op' => 'end', 'failed' => $outcome['failures'] !== []]);
        fclose($page->connection);
        Processes::browserRequests($reply['ids']);
        if (isset($reply['diagnostics'])) {
            $outcome['browser'] = json_encode($reply['diagnostics'], JSON_THROW_ON_ERROR);
        }
    }
}
