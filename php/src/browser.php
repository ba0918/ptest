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

trait BrowserSearch
{
    public function getByRole(string $role, ?string $name = null): BrowserLocator { return $this->find(['role', $role, $name]); }
    public function getByLabel(string $label): BrowserLocator { return $this->find(['label', $label]); }
    public function getByText(string $text): BrowserLocator { return $this->find(['text', $text]); }
    public function getByTestId(string $id): BrowserLocator { return $this->find(['testId', $id]); }
    public function locator(string $css): BrowserLocator { return $this->find(['css', $css]); }
}

final class BrowserLocator
{
    use BrowserSearch;

    /** @internal */
    public function __construct(private \Closure $send, private array $query) {}

    private function find(array $part): self
    {
        return new self($this->send, [...$this->query, $part]);
    }

    public function click(int $timeoutMs = 5000): void { ($this->send)('click', $this->query, $timeoutMs); }
    public function fill(string $value, int $timeoutMs = 5000): void { ($this->send)('fill', $this->query, $timeoutMs, $value); }
    public function select(string $value, int $timeoutMs = 5000): void { ($this->send)('select', $this->query, $timeoutMs, $value); }
    public function check(int $timeoutMs = 5000): void { ($this->send)('check', $this->query, $timeoutMs); }
    public function uncheck(int $timeoutMs = 5000): void { ($this->send)('uncheck', $this->query, $timeoutMs); }
    public function press(string $key, int $timeoutMs = 5000): void { ($this->send)('press', $this->query, $timeoutMs, $key); }
}

final class BrowserPage
{
    use BrowserSearch;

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

    private function find(array $part): BrowserLocator
    {
        return new BrowserLocator($this->step(...), [$part]);
    }

    public function visit(string $path, int $timeoutMs = 5000): void { $this->step('visit', $path, $timeoutMs); }
    public function back(int $timeoutMs = 5000): void { $this->step('back', 'page', $timeoutMs); }
    public function forward(int $timeoutMs = 5000): void { $this->step('forward', 'page', $timeoutMs); }
    public function reload(int $timeoutMs = 5000): void { $this->step('reload', 'page', $timeoutMs); }
    public function select(string $label, string $value, int $timeoutMs = 5000): void { $this->step('select', $label, $timeoutMs, $value); }
    public function fill(string $label, string $value, int $timeoutMs = 5000): void { $this->getByLabel($label)->fill($value, $timeoutMs); }
    public function click(string $name, int $timeoutMs = 5000): void { $this->getByRole('button', $name)->click($timeoutMs); }

    public function expectText(string $selector, string $expected, int $timeoutMs = 5000): void
    {
        Runtime::countAssertion();
        $this->step('expectText', $selector, $timeoutMs, $expected);
    }

    public function expectPath(string $expected, int $timeoutMs = 5000): void
    {
        Runtime::countAssertion();
        $this->step('expectPath', $expected, $timeoutMs, $expected);
    }

    private function step(string $op, string|array $target, int $timeoutMs, ?string $value = null): void
    {
        if (self::$page !== $this) {
            throw new \LogicException('Browser page belongs to a finished test');
        }
        if ($timeoutMs <= 0) {
            throw new \InvalidArgumentException('timeoutMs must be positive');
        }
        $reply = $this->request(compact('op', 'target', 'value', 'timeoutMs'));
        if (isset($reply['failed'])) {
            if (is_array($target)) {
                $target = json_encode($target, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES);
            } elseif ($op === 'visit') {
                $target = preg_split('/[?#]/', $target)[0];
            }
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
