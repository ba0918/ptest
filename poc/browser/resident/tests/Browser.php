<?php
require_once __DIR__.'/../Page.php';

use Ptest\Test;
use function Ptest\assert_eq;

#[Test]
function save(): void
{
    $page = new Page();
    $page->visit('/');
    $name = getenv('POC_NAME') ?: 'Alice';
    $page->fill('Name', $name);
    $page->click('Save');
    $page->expectText('#done', 'saved:'.$name);
    assert_eq('/saved', $page->path());
}

#[Test]
function home(): void
{
    $page = new Page();
    $page->visit('/');
    $page->expectText('h1', 'Welcome');
}
