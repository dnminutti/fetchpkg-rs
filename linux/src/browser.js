// Lists the Sony links of the current page in an overlay and reports the chosen ones to the
// host application as a private URL.
(() => {
  document.getElementById('fetchpkg-overlay')?.remove();
  const usable = url => {
    let u;
    try { u = new URL(url); } catch { return false; }
    if (!/(^|\.)playstation\.net$/i.test(u.hostname) || !/\.(pkg|json)$/i.test(u.pathname)) return false;
    if (/_sc\.pkg$|-DP\.pkg$|\.json$/i.test(u.pathname)) return true;
    if (/\/ppkgo\//i.test(u.pathname) || u.hostname === 'gs2.ww.prod.dl.playstation.net') return true;
    // Single pieces cannot be turned into a complete package.
    return !/\/app\/pkg\/|_\d+\.pkg$/i.test(u.pathname);
  };
  const links = new Map();
  for (const a of document.querySelectorAll('a[href]')) {
    if (!usable(a.href) || links.has(a.href)) continue;
    const near = a.closest('tr, article, li, section, .card, div');
    links.set(a.href, (a.innerText || near?.innerText || '').replace(/\s+/g, ' ').trim().slice(0, 200));
  }
  if (!links.size) {
    alert('No Sony PKG/JSON links were found on this page. Open an update or DLC entry first, then try again.');
    return;
  }

  const element = (tag, css, text) => {
    const e = document.createElement(tag);
    e.style.cssText = css;
    if (text) e.textContent = text;
    return e;
  };
  const overlay = element('div', 'position:fixed;inset:0;z-index:2147483647;background:#000a;display:flex;align-items:center;justify-content:center');
  overlay.id = 'fetchpkg-overlay';
  const box = element('div', 'background:#1e1f24;color:#eee;font:14px sans-serif;padding:16px;border-radius:8px;width:min(900px,90vw);max-height:80vh;display:flex;flex-direction:column;gap:12px');
  const list = element('div', 'overflow:auto;display:flex;flex-direction:column;gap:8px');
  box.append(element('strong', '', 'Select packages to add'), list);
  const checks = [];
  for (const [url, text] of links) {
    const row = element('label', 'display:flex;gap:8px;align-items:flex-start;cursor:pointer');
    const check = element('input', 'margin-top:3px;appearance:auto');
    check.type = 'checkbox';
    check.checked = links.size === 1;
    const body = element('span', 'word-break:break-all');
    body.append(element('div', '', text || 'Package'), element('div', 'color:#9ab;font-size:12px', url));
    row.append(check, body);
    list.append(row);
    checks.push([check, url]);
  }
  const buttons = element('div', 'display:flex;justify-content:flex-end;gap:8px');
  const button = (text, action) => {
    const b = element('button', 'padding:6px 14px;background:#3a3d46;color:#eee;border:0;border-radius:4px;cursor:pointer', text);
    b.onclick = action;
    buttons.append(b);
  };
  button('Cancel', () => overlay.remove());
  button('Add selected', () => {
    const chosen = checks.filter(([check]) => check.checked).map(([, url]) => url);
    overlay.remove();
    if (!chosen.length) return;
    const message = 'fetchpkg:add?' + chosen.map(encodeURIComponent).join('&');
    // WebView2 has a message channel; WebKitGTK intercepts the navigation instead.
    if (window.ipc) window.ipc.postMessage(message); else location.href = message;
  });
  box.append(buttons);
  overlay.append(box);
  document.body.append(overlay);
})();
