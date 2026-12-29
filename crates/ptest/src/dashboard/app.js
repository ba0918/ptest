// Loaded in <head> without defer, so that the theme and the mutant switch are set before the first paint.
(() => {
  const root = document.documentElement;
  const recall = key => { try { return localStorage.getItem(key) } catch { return null } };
  const remember = (key, value) => { try { localStorage.setItem(key, value) } catch {} };

  const dark = matchMedia('(prefers-color-scheme: dark)');
  const applyTheme = () => { root.dataset.theme = recall('theme') ?? (dark.matches ? 'dark' : 'light') };
  applyTheme();
  dark.addEventListener('change', applyTheme);
  let mutantsApplied = () => {}; // the file page replaces it
  const applyMutants = (shown = recall('mutants') === 'off' ? 'off' : 'on') => {
    root.dataset.mutants = shown;
    document.querySelector('.toggle')?.setAttribute('aria-checked', shown === 'on');
    mutantsApplied();
  };
  applyMutants();
  // another tab changed a switch, or the page came back from the back/forward cache
  addEventListener('storage', () => { applyTheme(); applyMutants() });
  addEventListener('pageshow', () => { applyTheme(); applyMutants() });

  addEventListener('DOMContentLoaded', () => {
    applyMutants();
    document.querySelector('.theme').onclick = () => {
      root.dataset.theme = root.dataset.theme === 'dark' ? 'light' : 'dark';
      remember('theme', root.dataset.theme);
    };
    for (const time of document.querySelectorAll('time')) {
      const at = new Date(time.dateTime), two = n => String(n).padStart(2, '0');
      time.textContent = `${at.getFullYear()}-${two(at.getMonth() + 1)}-${two(at.getDate())} ${two(at.getHours())}:${two(at.getMinutes())}`;
    }
    const file = document.querySelector('main.file');
    if (file) filePage(file);
  });

  function filePage(file) {
    const code = file.querySelector('.code'), detail = file.querySelector('.detail');
    const unselected = detail.innerHTML;
    let selected = null;

    const clear = () => {
      selected?.classList.remove('sel');
      selected = null;
      detail.innerHTML = unselected;
    };
    const select = async row => {
      selected?.classList.remove('sel');
      selected = row;
      row.classList.add('sel');
      const wanted = row.dataset.select ?? 'line=' + row.id.slice(1);
      let html;
      try {
        const { path, version } = file.dataset;
        html = await (await fetch(`/detail?path=${encodeURIComponent(path)}&version=${version}&${wanted}`)).text();
      } catch {
        html = '<p>ptest dashboard does not answer. Start it again, then reload the page.</p>';
      }
      // a later selection may have been answered first
      if (selected === row) detail.innerHTML = html;
    };

    code.addEventListener('click', event => {
      const row = event.target.closest('.ln, .note:not(.st)');
      if (!row) return;
      if (event.target.closest('a')) event.preventDefault();
      else if (!getSelection().isCollapsed) return; // selecting text to copy
      select(row);
    });
    code.addEventListener('keydown', event => {
      if (event.key === 'Enter' && event.target.matches('.note')) select(event.target);
    });

    const toggle = document.querySelector('.toggle');
    if (toggle) {
      const flip = event => {
        event.preventDefault();
        const shown = root.dataset.mutants === 'on' ? 'off' : 'on';
        remember('mutants', shown);
        applyMutants(shown);
      };
      toggle.addEventListener('click', flip);
      toggle.addEventListener('keydown', event => { if (event.key === ' ') flip(event) });
    }

    // the frame on the strip covers the lines that are now in the window
    const lines = code.getElementsByClassName('ln'), view = file.querySelector('.strip u');
    const first = test => {
      let from = 0, to = lines.length;
      while (from < to) {
        const middle = from + to >> 1;
        if (test(lines[middle].getBoundingClientRect())) to = middle; else from = middle + 1;
      }
      return from;
    };
    const frame = () => {
      if (!lines.length) return;
      const top = first(r => r.bottom > 84), end = first(r => r.top >= innerHeight);
      view.style.top = 100 * top / lines.length + '%';
      view.style.height = 100 * Math.max(0, end - top) / lines.length + '%';
    };
    frame();
    mutantsApplied = () => {
      if (root.dataset.mutants === 'off' && selected?.matches('.mu')) clear();
      frame();
    };
    addEventListener('scroll', frame, { passive: true });
    addEventListener('resize', frame);
  }
})();
