<?php
use Illuminate\Foundation\Application;
use Illuminate\Http\Request;
use Illuminate\Support\Facades\Route;
use Livewire\Livewire;
use Shop\Checkout;

require __DIR__.'/vendor/autoload.php';
foreach (glob(__DIR__.'/src/*.php') as $file) require_once $file;

$app = Application::configure(basePath: __DIR__)
    ->withMiddleware()
    ->withExceptions()
    ->withRouting(using: function () {
        Livewire::component('checkout', Checkout::class);
        Route::view('/checkout', 'store')->middleware('web');
    })->create();
$app->handleRequest(Request::capture());
