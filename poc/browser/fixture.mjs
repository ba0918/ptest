import { createServer } from 'node:http';
import { readFileSync } from 'node:fs';
import { once } from 'node:events';
import { WebSocketServer } from 'ws';

const assets = {
  '/react.js': 'react/umd/react.production.min.js',
  '/dom.js': 'react-dom/umd/react-dom.production.min.js',
  '/vue.js': '@vue/runtime-dom/dist/runtime-dom.global.prod.js',
};

function html(name, bad) {
  const value = bad ? 'WRONG' : 'OK';
  const button = `<button onclick="document.querySelector('#out').textContent='OK'">Save</button>`;
  const output = '<div id="out">pending</div>';
  const finish = `function finish(text) {
    const el = document.querySelector('#out');
    el.textContent = text;
    el.id = 'done';
  }`;
  const url = path => `/${path}?variant=${bad ? 'bad' : 'good'}`;
  switch (name) {
    case 'react':
      return `<div id="app"><button>Save</button><div id="out">pending</div></div>
        <script src="/react.js"></script><script src="/dom.js"></script><script>
        function App() {
          const [text, set] = React.useState('pending');
          return React.createElement(React.Fragment, null,
            React.createElement('button', {onClick: () => set('${value}')}, 'Save'),
            React.createElement('div', {id:'out'}, text));
        }
        ReactDOM.hydrateRoot(document.querySelector('#app'), React.createElement(App));
        </script>`;
    case 'vue':
      return `<div id="app"></div><script src="/vue.js"></script><script>
        const {createApp,h,ref} = VueRuntimeDOM;
        createApp({setup() {
          const text = ref('pending');
          return () => h('section', [
            h('button', {onClick: () => text.value = '${value}'}, 'Save'),
            h('div', {id:'out'}, text.value)
          ]);
        }}).mount('#app');
        </script>`;
    case 'overlay':
      return button + output + (bad ? '<div style="position:fixed;inset:0;z-index:9">Busy</div>' : '');
    case 'pointer':
      return button + output + (bad ? '<style>button {pointer-events:none}</style>' : '');
    case 'pseudoOverlay':
      return button + output + (bad ?
        '<style>body::after {content:"";position:fixed;inset:0;z-index:10;background:white}</style>' : '');
    case 'validation':
      return `<form onsubmit="event.preventDefault();document.querySelector('#out').textContent='WRONG'">
        <input required ${bad ? 'disabled' : ''}><button>Save</button></form><div id="out">OK</div>`;
    case 'scroll':
      return `<div style="height:3000px"></div>${button}${output}` +
        (bad ? '<style>body {overflow:hidden;height:200px}button {display:none}</style>' : '');
    case 'shadow':
      return `<div id="host"></div>${output}<script>
        const root = document.querySelector('#host').attachShadow({mode:'open'});
        root.innerHTML = '<button>Save</button>';
        root.querySelector('button').onclick = () => document.querySelector('#out').textContent = '${value}';
        </script>`;
    case 'frame':
      return `<iframe src="${url('inside')}"></iframe>`;
    case 'inside':
      return button.replace("'OK'", `'${value}'`) + output;
    case 'stylesheet':
      return `<link rel="stylesheet" href="${url('style.css')}"><div id="out">OK<span>WRONG</span></div>`;
    case 'externalHidden':
    case 'externalBlock':
      return `<link rel="stylesheet" href="${url('button.css')}&type=${name}">${button}${output}`;
    case 'responsive':
      return `<style>@media(max-width:${bad ? 900 : 700}px){#out{display:none}}</style>${output}`;
    case 'keyboard':
      return `<input>${bad ? '<button>Cancel</button>' : ''}${button}${output}`;
    case 'select':
      return `<select onchange="document.querySelector('#out').textContent=this.value">
        <option>Choose</option><option value="${value}">Japan</option></select>${output}`;
    case 'upload':
      return `<input type="file">${output}<script>${finish}
        document.querySelector('input').onchange = async e => {
          const text = await e.target.files[0].text();
          finish(${bad ? "''" : 'text'});
        };</script>`;
    case 'download':
      return `<a download href="${url('file')}">Export</a>`;
    case 'dialog':
      return `<button onclick="if(confirm('Save?')) document.querySelector('#out').textContent='${value}'">Save</button>${output}`;
    case 'popup':
      return `<a target="_blank" href="${url('receipt')}">Receipt</a>`;
    case 'receipt':
      return `<div id="out">${value}</div>`;
    case 'websocket':
      return `${output}<script>${finish}
        const ws = new WebSocket('ws://' + location.host + '${url('socket')}');
        ws.onmessage = e => { finish(e.data); ws.close(); };
        </script>`;
    case 'sse':
      return `${output}<script>${finish}
        const source = new EventSource('${url('events')}');
        source.onmessage = e => { source.close(); finish(e.data); };
        </script>`;
    case 'async':
    case 'http':
      return `${output}<script>${finish}
        fetch('${url('api')}&type=${name}').then(r => r.text()).then(finish);
        </script>`;
    case 'exception':
      return `<script>${bad ? 'throw Error("save failed")' : ''}</script><div id="done">OK</div>`;
    default:
      return null;
  }
}

export async function fixture() {
  const server = createServer((req, res) => {
    const {pathname, searchParams} = new URL(req.url, 'http://localhost');
    const bad = searchParams.get('variant') === 'bad';
    const value = bad ? 'WRONG' : 'OK';
    res.setHeader('Cache-Control', 'no-store');
    if (Object.hasOwn(assets, pathname)) {
      res.setHeader('Content-Type', 'application/javascript');
      return res.end(readFileSync(`node_modules/${assets[pathname]}`));
    }
    switch (pathname) {
      case '/api':
        if (searchParams.get('type') === 'http' && bad) res.statusCode = 500;
        return res.end(searchParams.get('type') === 'http' ? 'OK' : value);
      case '/events':
        res.setHeader('Content-Type', 'text/event-stream');
        return res.end(`data: ${value}\n\n`);
      case '/file':
        res.setHeader('Content-Disposition', 'attachment; filename=export.txt');
        return res.end(value);
      case '/style.css':
        res.setHeader('Content-Type', 'text/css');
        return res.end(bad ? '' : 'span {display:none}');
      case '/button.css':
        res.setHeader('Content-Type', 'text/css');
        return res.end(bad ? (searchParams.get('type') === 'externalBlock'
          ? 'button {pointer-events:none}' : 'button {display:none}') : 'button {display:block}');
    }
    const name = pathname.slice(1);
    const body = html(name, bad);
    if (body === null) return res.writeHead(404).end();
    res.setHeader('Content-Type', 'text/html; charset=utf-8');
    res.end(`<!doctype html><body data-case="${name}-${bad ? 'bad' : 'good'}">${body}</body>`);
  });
  const sockets = new WebSocketServer({server});
  sockets.on('connection', (socket, req) => {
    socket.send(req.url === '/socket?variant=bad' ? 'WRONG' : 'OK');
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  return {url: `http://127.0.0.1:${server.address().port}`, close() {
    for (const client of sockets.clients) client.terminate();
    sockets.close();
    server.close();
  }};
}
