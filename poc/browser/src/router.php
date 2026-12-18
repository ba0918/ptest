<?php
function saveName(string $name): string
{
    return 'saved:' . $name;
}

function homeTitle(): string
{
    return 'Welcome';
}

header('Cache-Control: no-store');
$path = parse_url($_SERVER['REQUEST_URI'], PHP_URL_PATH);
if ($path === '/api') {
    header('Content-Type: text/plain');
    echo saveName(file_get_contents('php://input'));
    return;
}
if ($path === '/login') {
    if (($_POST['name'] ?? '') === 'Alice') {
        setcookie('user', 'Alice');
        header('Location: /account', true, 303);
    }
    return;
}
if ($path === '/account') {
    echo '<h1 id="done">'.htmlspecialchars($_COOKIE['user'] ?? 'anonymous').'</h1>';
    return;
}
?>
<!doctype html><meta charset="utf-8">
<h1><?= homeTitle() ?></h1>
<form action="/login" method="post">
  <label>Name<input id="name" name="name"></label>
  <button id="login">Log in</button>
  <button type="button" id="save">Save</button>
</form>
<div id="result"></div>
<?php if ($path === '/blocked'): ?>
<div style="position:fixed;inset:0;z-index:10;background:white">Blocked</div>
<?php endif ?>
<script>
document.querySelector('#save').onclick = async () => {
  window.clicked = true;
  const body = document.querySelector('#name').value;
  const response = await fetch('/api', {method:'POST', body});
  const result = document.querySelector('#result');
  result.textContent = await response.text();
  history.pushState(null, '', '/saved');
  result.id = 'done';
};
</script>
