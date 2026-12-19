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

    public function text(int $timeoutMs = 5000): string { return ($this->send)('text', $this->query, $timeoutMs); }
    public function value(int $timeoutMs = 5000): string { return ($this->send)('value', $this->query, $timeoutMs); }
    public function attribute(string $name, int $timeoutMs = 5000): ?string { return ($this->send)('attribute', $this->query, $timeoutMs, null, $name); }
    public function count(): int { return ($this->send)('count', $this->query, 5000); }

    public function waitForTextChange(string $before, int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, $before); }
    public function waitForValueChange(string $before, int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, $before); }
    public function waitForAttributeChange(string $name, ?string $before, int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, $before, $name); }

    public function expectVisible(int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, 'visible'); }
    public function assertVisible(): void { ($this->send)(__FUNCTION__, $this->query, 5000, 'visible'); }
    public function waitForVisible(int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, 'visible'); }

    public function expectHidden(int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, 'hidden'); }
    public function assertHidden(): void { ($this->send)(__FUNCTION__, $this->query, 5000, 'hidden'); }
    public function waitForHidden(int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, 'hidden'); }

    public function expectEnabled(int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, true); }
    public function assertEnabled(): void { ($this->send)(__FUNCTION__, $this->query, 5000, true); }
    public function waitForEnabled(int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, true); }

    public function expectDisabled(int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, true); }
    public function assertDisabled(): void { ($this->send)(__FUNCTION__, $this->query, 5000, true); }
    public function waitForDisabled(int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, true); }

    public function expectChecked(int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, true); }
    public function assertChecked(): void { ($this->send)(__FUNCTION__, $this->query, 5000, true); }
    public function waitForChecked(int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, true); }

    public function expectUnchecked(int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, true); }
    public function assertUnchecked(): void { ($this->send)(__FUNCTION__, $this->query, 5000, true); }
    public function waitForUnchecked(int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, true); }

    public function expectText(string $text, int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, $text); }
    public function assertText(string $text): void { ($this->send)(__FUNCTION__, $this->query, 5000, $text); }
    public function waitForText(string $text, int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, $text); }

    public function expectTextContains(string $part, int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, $part); }
    public function assertTextContains(string $part): void { ($this->send)(__FUNCTION__, $this->query, 5000, $part); }
    public function waitForTextContains(string $part, int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, $part); }

    public function expectValue(string $value, int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, $value); }
    public function assertValue(string $value): void { ($this->send)(__FUNCTION__, $this->query, 5000, $value); }
    public function waitForValue(string $value, int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, $value); }

    public function expectAttribute(string $name, string $value, int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, $value, $name); }
    public function assertAttribute(string $name, string $value): void { ($this->send)(__FUNCTION__, $this->query, 5000, $value, $name); }
    public function waitForAttribute(string $name, string $value, int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, $value, $name); }

    public function expectCount(int $count, int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, $count); }
    public function assertCount(int $count): void { ($this->send)(__FUNCTION__, $this->query, 5000, $count); }
    public function waitForCount(int $count, int $timeoutMs = 5000): void { ($this->send)(__FUNCTION__, $this->query, $timeoutMs, $count); }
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
        $this->locator($selector)->expectText($expected, $timeoutMs);
    }

    public function expectPath(string $expected, int $timeoutMs = 5000): void
    {
        $this->step('expectPath', 'page', $timeoutMs, $expected);
    }

    public function assertPath(string $path): void { $this->step('assertPath', 'page', 5000, $path); }
    public function waitForPath(string $path, int $timeoutMs = 5000): void { $this->step('waitForPath', $path, $timeoutMs, $path); }

    /** @param array<string,string> $headers */
    public function expectHttpStatus(
        string $method, string $path, int $status, callable $trigger, array $headers = [], int $timeoutMs = 5000,
    ): void {
        $this->validate($timeoutMs);
        Runtime::countAssertion();
        $watch = $this->request(['op' => 'watch'] + compact('method', 'path', 'headers', 'timeoutMs'));
        try {
            $trigger();
        } catch (\Throwable $error) {
            $this->request(['op' => 'cancelWatch'] + $watch);
            throw $error;
        }
        $reply = $this->request(['op' => 'expectHttpStatus'] + $watch);
        $target = preg_split('/[?#]/', $path)[0];
        $message = "expectHttpStatus({$method} {$target}) failed: ";
        if (isset($reply['failed'])) {
            Runtime::failAssertion($message . $reply['failed']);
        }
        if ($reply['status'] !== $status) {
            Runtime::failAssertion($message . 'status mismatch', (string) $status, (string) $reply['status']);
        }
    }

    private function validate(int $timeoutMs): void
    {
        if (self::$page !== $this) {
            throw new \LogicException('Browser page belongs to a finished test');
        }
        if ($timeoutMs <= 0) {
            throw new \InvalidArgumentException('timeoutMs must be positive');
        }
    }

    private function step(
        string $op, string|array $target, int $timeoutMs, string|int|bool|null $value = null, ?string $attribute = null,
    ): mixed {
        $this->validate($timeoutMs);
        $verify = str_starts_with($op, 'expect') || str_starts_with($op, 'assert');
        if ($verify) {
            Runtime::countAssertion();
        }
        $reply = $this->request(compact('op', 'target', 'value', 'timeoutMs', 'attribute'));
        if (isset($reply['failed'])) {
            if (is_array($target)) {
                $target = json_encode($target, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES);
            } elseif ($op === 'visit') {
                $target = preg_split('/[?#]/', $target)[0];
            }
            if ($attribute !== null) {
                $target .= ", {$attribute}";
            }
            $message = "{$op}({$target}) failed: " . $reply['failed'];
            if ($verify) {
                $flags = JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES;
                Runtime::failAssertion($message, json_encode($value, $flags), json_encode($reply['actual'] ?? null, $flags));
            }
            throw new \RuntimeException($message);
        }
        return $reply['actual'] ?? null;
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
