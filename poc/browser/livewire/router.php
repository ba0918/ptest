<?php
use Illuminate\Foundation\Application;
use Illuminate\Http\Request;
use Illuminate\Support\Facades\Blade;
use Illuminate\Support\Facades\Route;
use Livewire\Component;
use Livewire\Livewire;

require __DIR__.'/vendor/autoload.php';

final class SaveForm extends Component
{
    public string $result = 'pending';
    public bool $broken;

    public function save(): void
    {
        $this->result = $this->broken ? 'WRONG' : 'OK';
    }

    public function render(): string
    {
        return '<div><button wire:click="save">Save</button><span id="out">{{ $result }}</span></div>';
    }
}

$app = Application::configure(basePath: __DIR__)
    ->withMiddleware()
    ->withExceptions()
    ->withRouting(using: function () {
        Livewire::component('save-form', SaveForm::class);
        Route::middleware('web')->get('/livewire-test', function (Request $request) {
            $variant = $request->query('variant') === 'bad' ? 'bad' : 'good';
            return Blade::render(<<<'BLADE'
                <!doctype html><html><head>@livewireStyles</head>
                <body data-case="livewire-{{ $variant }}">
                  <livewire:save-form :broken="$variant === 'bad'" />
                  @livewireScripts
                </body></html>
                BLADE, compact('variant'));
        });
    })->create();
$app->handleRequest(Request::capture());
