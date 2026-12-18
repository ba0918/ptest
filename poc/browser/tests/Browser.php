<?php
use Ptest\Test;
use function Ptest\{assert_eq, process_headers};

function browse(string $scenario): array
{
    $child = proc_open(['node', 'probe.mjs', $scenario], [['pipe', 'r'], ['pipe', 'w'], STDERR], $pipes);
    try {
        while (($line = fgets($pipes[1])) !== false) {
            $event = json_decode($line, true, flags: JSON_THROW_ON_ERROR);
            if (isset($event['request'])) {
                fwrite($pipes[0], json_encode(process_headers())."\n");
            } else {
                echo $line;
                return $event;
            }
        }
        throw new RuntimeException('Browser exited without a result');
    } finally {
        fclose($pipes[0]);
        fclose($pipes[1]);
        proc_close($child);
    }
}

#[Test]
function save(): void
{
    assert_eq('saved:Alice', browse('save')['actual']);
}

#[Test]
function home(): void
{
    assert_eq('Welcome', browse('home')['actual']);
}
