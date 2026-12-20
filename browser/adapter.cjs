// JSON lines over a private socket. The runner owns the lease; each PHP
// connection owns one page. Playwright objects never cross this boundary.
const net = require('node:net');
const http = require('node:http');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { createInterface } = require('node:readline');
const { randomBytes } = require('node:crypto');
const { resolve } = require('node:path');
const { setTimeout: delay } = require('node:timers/promises');

const loopback = '127.0.0.1';
const timeout = 5000;
const workers = new Map();
const sessions = new Set();
const opening = new Set();
let settings, browser, lease, idle, resident, captureFailures, releasing = false;

async function serve(number, config) {
    const args = ['-d', 'opcache.enable_cli=0', '-d', 'opcache.enable=0'];
    if (config.coverage) {
        if (config.extension) args.push('-d', `extension=${config.extension}`);
        args.push('-d', `ptest.share=${resolve('.ptest/share/_local')}`);
    }
    // The passthrough router makes even a static response a real PHP request.
    args.push('-S', `${loopback}:0`, '-t', config.public, config.router || config.passthrough);
    const id = `${config.prefix}_${number}`;
    const env = {...process.env, PTEST_BROWSER_ID: id, PTEST_WORKER: String(number)};
    delete env.PHP_CLI_SERVER_WORKERS;
    const command = process.platform === 'linux' ? process.argv[2] : config.php;
    if (process.platform === 'linux') args.unshift('--internal-browser-server', String(process.pid), config.php);
    const php = spawn(command, args, {env, stdio: ['ignore','ignore','pipe']});
    const origin = await new Promise((ok, fail) => {
        const timer = setTimeout(() => php.kill('SIGKILL'), timeout);
        php.once('error', error => { clearTimeout(timer); fail(error); });
        php.once('exit', () => {
            clearTimeout(timer);
            if (workers.get(id)?.php === php) workers.delete(id);
            fail(Error('cannot launch php -S'));
        });
        const lines = createInterface({input:php.stderr});
        lines.on('line', line => {
            const url = line.match(/Development Server \((http:\/\/127\.0\.0\.1:\d+)\) started/);
            if (url) {
                clearTimeout(timer);
                lines.close();
                php.stderr.resume();
                ok(url[1]);
            }
        });
    });
    workers.set(id, {origin, php});
}

async function reset() {
    await Promise.all([...sessions].map(s => s.close()));
    await Promise.all([...workers.values()].map(async ({php}) => {
        const exited = once(php, 'exit');
        php.kill('SIGKILL');
        await exited;
    }));
    if (browser) await browser.close().catch(() => {});
    browser = null;
}

async function configure(config, count) {
    if (JSON.stringify(config) !== JSON.stringify(settings) || !browser?.isConnected()) {
        await reset();
        settings = config;
        for (const origin of config.origins) {
            const u = new URL(origin);
            if (!['http:', 'https:'].includes(u.protocol) || u.pathname !== '/' || u.search || u.hash)
                throw Error('invalid browser.allow_origins');
        }
        let chromium;
        try {
            ({chromium} = require(process.env.CHROME ? 'playwright-core' : 'playwright'));
        } catch (error) {
            if (error.code !== 'MODULE_NOT_FOUND') throw error;
            throw Error('Playwright is missing. In the project, run npm install -D playwright then npx playwright install chromium');
        }
        try {
            browser = await chromium.launch({executablePath: process.env.CHROME, timeout: 15000});
        } catch (error) {
            if (!/executable doesn't exist/i.test(error.message)) throw error;
            if (process.env.CHROME) {
                throw Error('The executable specified by CHROME is missing. Set CHROME to a valid Chromium executable or unset CHROME to use Playwright’s Chromium.');
            }
            throw Error('Chromium is missing. In the project, run npx playwright install chromium');
        }
    }
    for (let n = 1; n <= count; n++) {
        if (!workers.has(`${config.prefix}_${n}`)) await serve(n, config);
    }
}

// A separate forward proxy per context sees each redirect hop, preflight
// and subframe. Inject only on the upstream leg, never in Chromium's headers.
async function transport(origin, run) {
    const username = 'ptest';
    const password = randomBytes(32).toString('hex');
    const authorization = 'Basic ' + Buffer.from(`${username}:${password}`).toString('base64');
    const realm = randomBytes(16).toString('hex');
    const challenge = `Basic realm="${realm}"`;
    const allowed = new Set(settings.origins.map(s => new URL(s).origin));
    const pending = new Set(), external = new Set(), tunnels = new Set(), ids = [], network = [];
    let closed = false, error = null;
    const proxy = http.createServer((req, res) => {
        if (req.headers['proxy-authorization'] !== authorization) {
            res.writeHead(407, {'Proxy-Authenticate':challenge});
            return res.end();
        }
        let url;
        try { url = new URL(req.url); } catch { return res.destroy(); }
        const managed = url.origin === origin;
        if (closed || url.protocol !== 'http:' || (!managed && !allowed.has(url.origin))) {
            return res.destroy();
        }
        const headers = {...req.headers, host: url.host, connection: 'close'};
        delete headers['proxy-connection'];
        delete headers['proxy-authorization'];
        delete headers['x-ptest'];
        const row = [req.method, url.pathname, null];
        network.push(row);
        const body = [];
        req.on('data', chunk => body.push(chunk));
        req.on('error', () => { if (managed) error = 'interrupted request'; });
        req.on('end', () => {
            if (closed) return res.destroy();
            if (managed && run) {
                const id = `${run}-${randomBytes(12).toString('hex')}`;
                headers['x-ptest'] = id;
                ids.push(id);
            }
            // Continue reading PHP's reply even if a navigation cancels the client.
            const upstream = http.request(url, {method: req.method, headers, agent: false}, reply => {
                row[2] = reply.statusCode;
                if (!res.destroyed) res.writeHead(reply.statusCode, reply.headers);
                reply.on('data', chunk => { if (!res.destroyed) res.write(chunk); });
                reply.on('end', () => res.end());
                reply.on('error', () => { if (managed) error = 'interrupted response'; res.destroy(); });
            });
            const active = managed ? pending : external;
            active.add(upstream);
            upstream.on('error', () => { if (managed) error = 'PHP server disconnected'; res.destroy(); });
            upstream.once('close', () => active.delete(upstream));
            upstream.end(Buffer.concat(body));
        });
    });
    proxy.on('connect', (req, socket, head) => {
        socket.on('error', () => socket.destroy());
        if (req.headers['proxy-authorization'] !== authorization) {
            return socket.end(`HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: ${challenge}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n`);
        }
        let url;
        try { url = new URL(`https://${req.url}`); } catch { return socket.destroy(); }
        if (closed || !allowed.has(url.origin)) return socket.destroy();
        const host = url.hostname.startsWith('[') ? url.hostname.slice(1,-1) : url.hostname;
        const upstream = net.connect(Number(url.port || 443), host, () => {
            socket.write('HTTP/1.1 200 Connection Established\r\n\r\n');
            upstream.write(head);
            upstream.pipe(socket).pipe(upstream);
        });
        tunnels.add(socket);
        socket.on('close', () => { upstream.destroy(); tunnels.delete(socket); });
        upstream.on('error', () => socket.destroy());
    });
    proxy.listen(0, loopback);
    await once(proxy, 'listening');
    return {
        proxy: {server:`http://${loopback}:${proxy.address().port}`},
        async authenticate(page, cdp) {
            // Older Playwright versions reuse proxy credentials for site challenges.
            const send = (method, args) => cdp.send(method, args).catch(error => {
                // A navigation or AbortController can retire a paused request before CDP resumes it.
                if (page.isClosed() || /Invalid InterceptionId/i.test(error.message)) return;
                return page.close().catch(() => {});
            });
            cdp.on('Fetch.requestPaused', ({requestId}) => send('Fetch.continueRequest', {requestId}));
            cdp.on('Fetch.authRequired', ({requestId, authChallenge}) => {
                const ours = authChallenge.source === 'Proxy' && authChallenge.realm === realm;
                return send('Fetch.continueWithAuth', {requestId, authChallengeResponse: ours
                    ? {response:'ProvideCredentials', username, password}
                    : {response:'CancelAuth'}});
            });
            await cdp.send('Fetch.enable', {handleAuthRequests:true});
        },
        network, ids,
        abort() {
            for (const req of pending) req.destroy();
            return pending.size !== 0;
        },
        async close() {
            closed = true;
            proxy.close();
            proxy.closeAllConnections();
            for (const req of external) req.destroy();
            for (const socket of tunnels) socket.destroy();
            await Promise.all([...pending].map(req => new Promise(ok => req.once('close', ok))));
            return error;
        }
    };
}

async function renderedText(cdp) {
    // Layout text includes CSS masking and display:contents children. Never use DOM node values.
    const {documents, strings} = await cdp.send('DOMSnapshot.captureSnapshot', {
        computedStyles:['visibility', 'opacity']
    });
    const {nodes, layout} = documents[0];
    const transparent = new Set();
    const parts = [];
    for (const [i, node] of layout.nodeIndex.entries()) {
        const [visibility, opacity] = layout.styles[i];
        if (strings[opacity] === '0') transparent.add(node);
        if (nodes.nodeType[node] !== 3 || strings[visibility] !== 'visible') continue;
        const text = strings[layout.text[i]]?.trim();
        const [, , width, height] = layout.bounds[i];
        if (!text || !width || !height) continue;
        let ancestor = node;
        while (ancestor >= 0 && !transparent.has(ancestor)) ancestor = nodes.parentIndex[ancestor];
        if (ancestor === -1) parts.push(text);
    }
    return parts;
}

function locate(page, query) {
    return query.reduce((scope, [kind, text, name]) => {
        switch (kind) {
            case 'role': return scope.getByRole(text, {name:name ?? undefined, exact:true});
            case 'label': return scope.getByLabel(text, {exact:true});
            case 'text': return scope.getByText(text, {exact:true});
            case 'testId': return scope.getByTestId(text);
            case 'css': return scope.locator(`css=${text}`);
            default: throw Error('unknown locator');
        }
    }, page);
}

// Read cardinality and value together, including when the page replaces a node mid-wait.
function sample(elements, {condition, attribute, retryMultiple}) {
    // Playwright resolves the list before it runs this callback. A detached node
    // invalidates the entire list: its replacement may already be visible.
    if (elements.some(el => !el.isConnected)) return {failed:'element replaced', retry:true};
    if (condition === 'Count') return {actual:elements.length};
    if (!elements.length) return condition === 'Hidden' ? {actual:'hidden'} :
        {actual:null, failed:'missing element', retry:true};
    if (elements.length > 1) return {actual:elements.length, failed:'multiple elements', retry:retryMultiple};
    const [el] = elements;
    switch (condition) {
        case 'Visible': case 'Hidden': {
            const box = el.getBoundingClientRect();
            const visible = box.width && box.height && el.checkVisibility({visibilityProperty:true});
            return {actual:visible ? 'visible' : 'hidden'};
        }
        case 'Text': case 'TextContains': {
            const visibility = {
                visibilityProperty:true, opacityProperty:true, contentVisibilityAuto:true
            };
            if (el.checkVisibility(visibility)) {
                const actual = el.innerText ?? el.textContent;
                const box = el.getBoundingClientRect();
                if (actual === '' || (box.width && box.height)) return {actual};
                // Text can extend beyond a zero-sized box unless that axis clips it.
                const style = getComputedStyle(el);
                if ((box.width || style.overflowX === 'visible') &&
                    (box.height || style.overflowY === 'visible')) {
                    const nodes = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
                    const range = document.createRange();
                    // Preserved spaces count on their own, not as evidence for other text.
                    const spacesOnly = !actual.trim();
                    while (nodes.nextNode()) {
                        const node = nodes.currentNode;
                        if (!spacesOnly && !node.data.trim()) continue;
                        // display:contents has no box of its own, even when its text paints.
                        let parent = node.parentElement;
                        if (getComputedStyle(parent).visibility !== 'visible') continue;
                        while (parent !== el && getComputedStyle(parent).display === 'contents') {
                            parent = parent.parentElement;
                        }
                        if (parent !== el && !parent.checkVisibility(visibility)) continue;
                        range.selectNodeContents(node);
                        for (const rect of range.getClientRects()) {
                            if (rect.width && rect.height) return {actual};
                        }
                    }
                }
            }
            return {actual:null, failed:'not rendered', retry:true};
        }
        case 'Enabled': case 'Disabled': {
            const disabled = el.matches(':disabled') ||
                el.closest('[aria-disabled]')?.getAttribute('aria-disabled') === 'true';
            return {actual:condition === 'Disabled' ? disabled : !disabled};
        }
        case 'Checked': case 'Unchecked': {
            const checked = el.matches('input[type=checkbox],input[type=radio]') ?
                String(el.checked) : el.getAttribute('aria-checked');
            return {actual:checked === (condition === 'Checked' ? 'true' : 'false')};
        }
        case 'Attribute': return {actual:el.getAttribute(attribute)};
        case 'Value':
            if (typeof el.value === 'string') return {actual:el.value};
            return {failed:'not a form control'};
        default: return {failed:'unknown condition'};
    }
}

async function observe(element, path, {op, value, timeoutMs, attribute}) {
    const deadline = performance.now() + timeoutMs;
    const getter = ['text','value','attribute','count'].includes(op);
    const change = op.endsWith('Change');
    const condition = getter ? op[0].toUpperCase() + op.slice(1) :
        op.replace(/^(expect|assert|waitFor)/, '').replace(/Change$/, '');
    let last = {failed:'timeout'};
    do {
        let timer, result;
        try {
            result = condition === 'Path' ? {actual:path()} : await Promise.race([
                element.evaluateAll(sample, {condition, attribute, retryMultiple:/^(expect|waitFor)/.test(op)}),
                new Promise(resolve => {
                    const remaining = deadline - performance.now();
                    if (remaining <= 0) return resolve();
                    timer = setTimeout(resolve, Math.min(2147483647, remaining));
                })
            ]);
        } catch (error) {
            if (!/execution context was destroyed|cannot find context/i.test(error.message)) throw error;
            result = {failed:'navigation', retry:true};
        } finally {
            clearTimeout(timer);
        }
        if (!result) return last;
        const {actual, failed} = result;
        if (failed && !result.retry) return result;
        if (!failed) {
            if (getter) return {actual};
            const matches = change ? actual !== value :
                condition === 'TextContains' ? actual.includes(value) : actual === value;
            if (matches) return {};
        }
        last = {actual, failed:failed ?? (condition === 'Attribute' && actual === null ?
            'missing attribute' : 'condition not met')};
        if (op.startsWith('assert') || op === 'count') break;
        const remaining = deadline - performance.now();
        if (remaining <= 0) break;
        await delay(Math.min(25, remaining));
    } while (performance.now() < deadline);
    return last;
}

// Match at request start, before the proxy injects instrumentation headers.
// A response is provisional until the PHP trigger returns: another request may still match.
function watchStatus(context, origin, {method, path, headers, timeoutMs}) {
    const deadline = performance.now() + timeoutMs;
    const filters = Object.entries(headers).map(([name,value]) => [name.toLowerCase(),value]);
    const pending = new Map();
    let match, timer, resolve, excluded = 0, multiple = false, finished = false, stopped = false;
    const result = new Promise(done => { resolve = done; });

    function stop(outcome) {
        stopped = true;
        clearTimeout(timer);
        context.off('request', start);
        context.off('response', received);
        context.off('requestfailed', interrupted);
        resolve(outcome);
    }
    function expire() {
        const remaining = deadline - performance.now();
        if (remaining > 0) {
            timer = setTimeout(expire, Math.min(remaining, 2147483647));
            return;
        }
        const failed = !finished ? 'trigger timeout' : match || pending.size ? 'response timeout' :
            excluded ? `excluded by headers: ${excluded}` : 'no matching request';
        stop({failed});
    }
    function active() {
        if (!stopped && performance.now() >= deadline) expire();
        return !stopped;
    }
    function complete() {
        if (!finished) return;
        if (multiple) stop({failed:'multiple matching requests'});
        else if (!pending.size && match?.response) stop(match.response);
    }
    async function start(request) {
        if (!active() || multiple || request.method() !== method) return;
        const url = new URL(request.url());
        if (url.origin !== origin || url.pathname !== path) return;
        const candidate = {};
        pending.set(request, candidate);
        // Playwright omits some headers (including Cookie) from the synchronous view.
        let sent = request.headers();
        if (filters.some(([name]) => !Object.hasOwn(sent, name))) {
            sent = await request.allHeaders().catch(() => sent);
            if (!active()) return;
        }
        pending.delete(request);
        if (!filters.every(([name,value]) => sent[name] === value)) {
            excluded++;
        } else if (match) {
            multiple = true;
        } else {
            match = {request, response:candidate.response};
        }
        complete();
    }
    function record(request, outcome) {
        if (!active()) return;
        const candidate = request === match?.request ? match : pending.get(request);
        if (!candidate || candidate.response) return;
        candidate.response = outcome;
        complete();
    }
    function received(reply) {
        record(reply.request(), {status:reply.status()});
    }
    function interrupted(request) {
        record(request, {failed:'interrupted before response'});
    }
    context.on('request', start);
    context.on('response', received);
    context.on('requestfailed', interrupted);
    expire();
    return {
        cancel: () => stop(null),
        finish() {
            if (active()) {
                finished = true;
                complete();
            }
            return result;
        }
    };
}

async function open({id, run}) {
    if (!workers.has(id)) {
        const number = Number(id.slice(settings.prefix.length + 1));
        if (!Number.isSafeInteger(number) || number < 1 || id !== `${settings.prefix}_${number}`)
            throw Error('invalid browser worker');
        await serve(number,settings);
    }
    const {origin,php} = workers.get(id);
    const bridge = await transport(origin, run);
    const watches = new Map();
    let nextWatch = 0;
    let context, page, cdp, step = null, closing, diagnostics, lost = false;
    const unavailable = () => !browser?.isConnected() || page.isClosed() || lost;
    function losePage() {
        lost = true;
        for (const watch of watches.values()) watch.cancel();
    }
    async function capture() {
        if (unavailable()) return {step, path:null, network:bridge.network, snapshot:null};
        const current = path();
        const fields = page.locator('body').evaluate(body => {
            const visible = element => element.checkVisibility({
                visibilityProperty:true, opacityProperty:true, contentVisibilityAuto:true
            });
            const parts = [];
            for (const element of body.querySelectorAll('input, textarea, select, [aria-label], img')) {
                if (!visible(element)) continue;
                parts.push(element.getAttribute('aria-label'));
                if (getComputedStyle(element).webkitTextSecurity !== 'none') continue;
                if (element instanceof HTMLImageElement) parts.push(element.alt);
                if (element instanceof HTMLSelectElement) {
                    for (const option of element.selectedOptions) {
                        if (getComputedStyle(option).webkitTextSecurity === 'none') parts.push(option.label);
                    }
                } else if (element instanceof HTMLTextAreaElement ||
                    (element instanceof HTMLInputElement &&
                        ['text','search','email','tel','number','date','time','button','submit'].includes(element.type))) {
                    parts.push(element.value);
                }
            }
            return parts.filter(Boolean);
        }, undefined, {timeout: 500});
        let timer;
        const parts = await Promise.race([
            Promise.all([renderedText(cdp), fields]),
            new Promise(resolve => { timer = setTimeout(() => resolve(null), 500); })
        ]).catch(() => null);
        clearTimeout(timer);
        const snapshot = parts?.flat().join('\n');
        return {step, path: current, network: bridge.network,
            snapshot: snapshot == null ? null : [...snapshot].slice(0, 1200).join('')};
    }
    const session = {
        abort() {
            if (bridge.abort() && workers.get(id)?.php === php) {
                workers.delete(id);
                php.kill('SIGKILL');
            }
            return session.close();
        },
        close() {
            if (!closing) closing = (async () => {
                for (const watch of watches.values()) watch.cancel();
                watches.clear();
                const drain = bridge.close();
                await context?.close().catch(() => {});
                const error = await drain;
                sessions.delete(session);
                return error;
            })();
            return closing;
        },
        async action(message) {
            const {op, target, value, failed, timeoutMs} = message;
            if (op === 'capture') {
                if (captureFailures) diagnostics = await capture();
                return {};
            }
            if (op === 'cancelWatch' || op === 'expectHttpStatus') {
                const watch = watches.get(message.watch);
                if (op === 'cancelWatch') {
                    watch.cancel();
                    watches.delete(message.watch);
                    return {};
                }
                step = op;
                const result = await watch.finish();
                watches.delete(message.watch);
                if (unavailable() || !result) throw Error('browser disconnected');
                return result;
            }
            if (unavailable() && !(op === 'end' && failed))
                throw Error('browser disconnected');
            if (op === 'end') {
                if (failed && captureFailures) diagnostics ??= await capture();
                const error = await session.close();
                if (failed && !captureFailures) {
                    const network = bridge.network.filter(([, , status]) => status >= 400 && status < 600);
                    if (network.length) diagnostics = {network};
                }
                return {ids: bridge.ids, diagnostics, error};
            }
            step = op === 'watch' ? 'expectHttpStatus' : op;
            if (op === 'watch') {
                const watch = ++nextWatch;
                watches.set(watch, watchStatus(context, origin, message));
                return {watch};
            }
            const options = {timeout:timeoutMs};
            try {
                const element = Array.isArray(target) ? locate(page, target) : null;
                switch (op) {
                    case 'visit': {
                        const url = new URL(target, origin);
                        if (!target.startsWith('/') || url.origin !== origin) throw Error('not a site path');
                        await page.goto(url.href, options);
                        break;
                    }
                    case 'back': await page.goBack(options); break;
                    case 'forward': await page.goForward(options); break;
                    case 'reload': await page.reload(options); break;
                    case 'fill': case 'press': await element[op](value, options); break;
                    case 'select': await (element ?? page.getByLabel(target,{exact:true})
                        .or(page.getByRole('combobox',{name:target,exact:true}))
                        .or(page.getByRole('listbox',{name:target,exact:true}))).selectOption({value}, options); break;
                    case 'click': case 'check': case 'uncheck': await element[op](options); break;
                    default: {
                        const result = await observe(element, path, message);
                        if (unavailable()) throw Error('browser disconnected');
                        return result;
                    }
                }
                return {};
            } catch (error) {
                if (unavailable())
                    throw Error('browser disconnected');
                if (error.name === 'TimeoutError') return {failed:'timeout'};
                // The full Playwright error also includes page HTML and link URLs.
                const [summary] = error.message.split('\n', 1);
                if (/^(?:locator\.\w+: )?(?:Error: )?strict mode violation:/.test(summary)) {
                    const count = summary.match(/resolved to (\d+) elements:$/)?.[1];
                    return {failed:count ? `multiple elements (${count})` : 'multiple elements'};
                }
                return {failed:'browser operation failed'};
            }
        }
    };
    function path() {
        if (unavailable()) throw Error('browser disconnected');
        try {
            const url = new URL(page.url());
            return ['http:', 'https:'].includes(url.protocol) ? url.pathname : null;
        } catch { return null; }
    }
    sessions.add(session);
    try {
        context = await browser.newContext({serviceWorkers:'block', proxy:bridge.proxy});
        context.setDefaultTimeout(timeout);
        const secure = new WeakMap();
        context.on('request', request => {
            if (!request.url().startsWith('https:')) return;
            const row = [request.method(),new URL(request.url()).pathname,null];
            secure.set(request,row);
            bridge.network.push(row);
        });
        context.on('response', response => {
            const row = secure.get(response.request());
            if (row) row[2] = response.status();
        });
        page = await context.newPage();
        cdp = await context.newCDPSession(page);
        await bridge.authenticate(page, cdp);
        page.on('crash', losePage);
        page.on('close', losePage);
        return session;
    } catch (error) {
        await session.close();
        throw error;
    }
}

function schedule() {
    clearTimeout(idle);
    idle = setTimeout(shutdown, 300000);
}
async function shutdown(socket) {
    clearTimeout(idle);
    server.close();
    await reset();
    if (socket) socket.end('ok\n');
}
async function release(socket) {
    releasing = true;
    await Promise.allSettled([...opening]);
    await Promise.all([...sessions].map(s => s.abort()));
    if (!resident) await shutdown(socket);
    else {
        schedule();
        socket?.end('ok\n');
    }
    lease = null;
    releasing = false;
}

const server = net.createServer(async socket => {
    let session;
    socket.once('close', () => session?.abort());
    socket.on('error', () => socket.destroy());
    try {
        for await (const line of createInterface({input: socket})) {
            const msg = JSON.parse(line);
            if (msg.command === 'lease' && !lease) {
                lease = socket;
                resident = msg.resident;
                clearTimeout(idle);
                socket.write(`ok ${process.argv[3]}\n`);
                continue;
            } else if (msg.command === 'configure' && lease === socket) {
                captureFailures = msg.diagnostics;
                await configure(msg.settings, msg.count);
            } else if (msg.command === 'release' && lease === socket) {
                return await release(socket);
            } else if (msg.command === 'stop' && !lease) {
                return await shutdown(socket);
            } else if (msg.op && lease && !releasing && socket !== lease) {
                if (!session) {
                    const pending = open(msg);
                    opening.add(pending);
                    try { session = await pending; }
                    finally { opening.delete(pending); }
                    if (releasing || socket.destroyed) return;
                }
                socket.write(JSON.stringify(await session.action(msg)) + '\n');
                if (msg.op === 'end') return socket.end();
                continue;
            } else throw Error('resident browser is busy');
            socket.write('ok\n');
        }
    } catch (error) {
        socket.end(JSON.stringify({error:error.message}) + '\n');
    } finally {
        if (session) await session.close();
        if (lease === socket) await release();
    }
});
process.umask(0o077);
server.listen(process.argv[1], () => { schedule(); process.stdout.write('ready\n'); });
