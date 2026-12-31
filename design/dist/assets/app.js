// Shared behavior for every design page: theme, settings values, generic controls,
// palette readout and pixel loaders. Controls are declared in markup with data attributes (see README.md).
(() => {
  const AK = (window.AK = window.AK || {});
  const PREFIX = 'akerflux.design.';

  AK.store = {
    get(name, fallback) {
      try {
        const raw = localStorage.getItem(PREFIX + name);
        return raw === null ? fallback : JSON.parse(raw);
      } catch (_) {
        return fallback;
      }
    },
    set(name, value) {
      try { localStorage.setItem(PREFIX + name, JSON.stringify(value)); } catch (_) { /* storage unavailable */ }
    },
  };

  // Ranges and defaults from Settings (ui/theme.slint) and ui/settings.slint.
  AK.settings = {
    'scale': { min: 75, max: 150, step: 5, def: 100, suffix: '%', css: ['--ui-scale', (v) => String(v / 100)] },
    'provider-logo': { min: 50, max: 150, step: 5, def: 70, suffix: '%', css: ['--logo-scale', (v) => String(v / 100)] },
    'chat-row-height': { min: 24, max: 64, step: 1, def: 30, suffix: ' px', css: ['--chat-row-height', (v) => v + 'px'] },
    'subagent-row-height': { min: 24, max: 64, step: 1, def: 25, suffix: ' px', css: ['--subagent-row-height', (v) => v + 'px'] },
    'chat-row-gap': { min: 0, max: 16, step: 1, def: 5, suffix: ' px', css: ['--chat-row-gap', (v) => v + 'px'] },
    'subagent-row-gap': { min: 0, max: 16, step: 1, def: 3, suffix: ' px', css: ['--subagent-row-gap', (v) => v + 'px'] },
    'chat-font': { min: 10, max: 24, step: 1, def: 13, suffix: ' px', css: ['--font-chat', (v) => v + 'px'] },
    'input-font': { min: 10, max: 24, step: 1, def: 14, suffix: ' px', css: ['--font-input', (v) => v + 'px'] },
    'agent-font': { min: 10, max: 24, step: 1, def: 14, suffix: ' px', css: ['--font-agent', (v) => v + 'px'] },
    'user-font': { min: 10, max: 24, step: 1, def: 14, suffix: ' px', css: ['--font-user', (v) => v + 'px'] },
    'text-spacing': { min: 100, max: 160, step: 5, def: 120, suffix: '%', css: ['--text-spacing', (v) => String(v / 100)] },
    'tool-lines': { min: 1, max: 20, step: 1, def: 2, suffix: '', css: ['--tool-lines', (v) => String(v)] },
    'kept-chats': { min: 1, max: 20, step: 1, def: 5, suffix: '' },
    'max-subagents': { min: 1, max: 50, step: 1, def: 10, suffix: '' },
  };

  AK.get = (key) => AK.store.get('setting.' + key, AK.settings[key].def);

  function paintStepper(el, value, cfg) {
    el.querySelector('.stepper__value').textContent = value + cfg.suffix;
    el.querySelector('[data-step="-1"]').disabled = value <= cfg.min;
    el.querySelector('[data-step="1"]').disabled = value >= cfg.max;
  }

  AK.set = (key, requested) => {
    const cfg = AK.settings[key];
    const value = Math.min(cfg.max, Math.max(cfg.min, requested));
    AK.store.set('setting.' + key, value);
    if (cfg.css) document.documentElement.style.setProperty(cfg.css[0], cfg.css[1](value));
    document.querySelectorAll(`.stepper[data-setting="${key}"]`).forEach((el) => paintStepper(el, value, cfg));
    document.dispatchEvent(new CustomEvent('ak:setting', { detail: { key, value } }));
    return value;
  };

  // Same order and groups as Theme.names in ui/theme.slint.
  const THEME_GROUPS = [
    ['Dark', ['Midnight', 'Graphite', 'Ember', 'Forest', 'Ocean', 'Plum', 'Rose', 'Onyx']],
    ['Light', ['Daylight', 'Paper', 'Sage', 'Lilac']],
  ];
  AK.themes = THEME_GROUPS.flatMap(([, names]) => names.map((name) => name.toLowerCase()));
  AK.setTheme = (name) => {
    if (!AK.themes.includes(name)) return;
    document.documentElement.dataset.theme = name;
    AK.store.set('theme', name);
    document.querySelectorAll('[data-theme-dropdown]').forEach((root) => root.querySelectorAll('.dropdown__item').forEach((item) => {
      const on = item.dataset.value === name;
      item.classList.toggle('is-active', on);
      if (on) root.querySelector('.dropdown__btn span').textContent = item.textContent;
    }));
  };

  function renderThemeDropdowns() {
    const arrow = '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m6 9 6 6 6-6"/></svg>';
    document.querySelectorAll('[data-theme-dropdown]').forEach((root) => {
      const id = `dd-theme-${root.dataset.themeDropdown}`;
      const items = THEME_GROUPS.map(([group, names]) => `<div class="dropdown__group">${group}</div>` +
        names.map((name) => `<button class="dropdown__item" type="button" data-value="${name.toLowerCase()}">${name}</button>`).join('')).join('');
      root.innerHTML = `<button class="dropdown__btn" type="button" data-toggle="#${id}" aria-expanded="false"><span></span>${arrow}</button>` +
        `<div class="dropdown__menu" id="${id}" data-popover hidden>${items}</div>`;
      root.querySelectorAll('.dropdown__item').forEach((item) => item.addEventListener('click', () => {
        AK.setTheme(item.dataset.value);
        openPopover(document.getElementById(id), false);
      }));
    });
  }

  function openPopover(el, open) {
    el.hidden = !open;
    document.querySelectorAll(`[data-toggle="#${el.id}"]`).forEach((t) => t.setAttribute('aria-expanded', String(open)));
  }

  function initUnboundStepper(el) {
    const cfg = { min: +el.dataset.min, max: +el.dataset.max, step: +el.dataset.step || 1, def: +el.dataset.value, suffix: el.dataset.suffix || '' };
    const paint = (v) => { el.dataset.current = String(v); paintStepper(el, v, cfg); };
    paint(cfg.def);
    el.querySelectorAll('button[data-step]').forEach((b) => b.addEventListener('click', () => {
      paint(Math.min(cfg.max, Math.max(cfg.min, +el.dataset.current + cfg.step * +b.dataset.step)));
    }));
  }

  function initSettingStepper(el) {
    const key = el.dataset.setting;
    const cfg = AK.settings[key];
    el.querySelectorAll('button[data-step]').forEach((b) => b.addEventListener('click', () => {
      AK.set(key, AK.get(key) + cfg.step * +b.dataset.step);
    }));
  }

  function restoreStore(store, apply) {
    if (!store) return;
    const saved = AK.store.get(store, null);
    if (saved !== null) apply(saved);
  }

  function initSegmented(seg) {
    const store = seg.dataset.store;
    const mark = (value) => seg.querySelectorAll('button').forEach((b) => b.classList.toggle('is-active', b.dataset.value === value));
    seg.querySelectorAll('button').forEach((b) => b.addEventListener('click', () => {
      mark(b.dataset.value);
      if (store) AK.store.set(store, b.dataset.value);
    }));
    restoreStore(store, mark);
  }

  function initToggle(el) {
    const store = el.dataset.store;
    const paint = (on) => el.setAttribute('aria-checked', String(on));
    el.addEventListener('click', () => {
      const on = el.getAttribute('aria-checked') !== 'true';
      paint(on);
      if (store) AK.store.set(store, on);
    });
    restoreStore(store, paint);
  }

  function initDropdown(root) {
    const menu = root.querySelector('.dropdown__menu');
    const label = root.querySelector('.dropdown__btn span');
    const store = root.dataset.store;
    const mark = (value) => menu.querySelectorAll('.dropdown__item').forEach((item) => {
      const on = item.dataset.value === value;
      item.classList.toggle('is-active', on);
      if (on) label.textContent = item.textContent.trim();
    });
    menu.querySelectorAll('.dropdown__item').forEach((item) => item.addEventListener('click', () => {
      mark(item.dataset.value);
      if (store) AK.store.set(store, item.dataset.value);
      openPopover(menu, false);
    }));
    restoreStore(store, mark);
  }

  function initTabs(root) {
    const tabs = root.querySelectorAll('[data-tab]');
    const title = root.querySelector('[data-title]');
    const show = (name) => {
      tabs.forEach((t) => t.classList.toggle('is-active', t.dataset.tab === name));
      root.querySelectorAll('[data-pane]').forEach((p) => { p.hidden = p.dataset.pane !== name; p.classList.toggle('is-active', p.dataset.pane === name); });
      const active = [...tabs].find((t) => t.dataset.tab === name);
      if (title && active) title.textContent = active.textContent.trim();
    };
    tabs.forEach((t) => t.addEventListener('click', () => show(t.dataset.tab)));
    const first = [...tabs].find((t) => t.classList.contains('is-active')) || tabs[0];
    if (first) show(first.dataset.tab);
  }

  AK.init = (root = document) => {
    root.querySelectorAll('.stepper').forEach((el) => (el.dataset.setting ? initSettingStepper(el) : initUnboundStepper(el)));
    root.querySelectorAll('[data-segmented]').forEach(initSegmented);
    root.querySelectorAll('[role="switch"], .check:not(.msg-check)').forEach(initToggle);
    root.querySelectorAll('.dropdown[data-dropdown]').forEach(initDropdown);
    root.querySelectorAll('[data-tabs]').forEach(initTabs);
    root.querySelectorAll('[data-popover]').forEach((el) => { el.hidden = true; });
    Object.keys(AK.settings).forEach((key) => AK.set(key, AK.get(key)));
  };

  AK.applyTheme = () => AK.setTheme(AK.store.get('theme', 'midnight'));

  // Token names from src/styles/_tokens.scss. Values are read back from the compiled CSS.
  const TOKENS = ['bg', 'panel', 'surface', 'elevated', 'border', 'border-strong', 'text', 'muted', 'faint',
    'accent', 'accent-fg', 'accent-soft', 'hover', 'selected', 'selection-bg', 'selection-fg',
    'add-bg', 'add-fg', 'del-bg', 'del-fg', 'hunk-bg', 'success', 'warning', 'danger', 'info', 'scrim'];
  function renderPalettes() {
    document.querySelectorAll('[data-palette]').forEach((el) => {
      const style = getComputedStyle(el);
      el.innerHTML = TOKENS.map((t) => {
        const value = style.getPropertyValue('--c-' + t).trim();
        return `<div class="swatch"><div class="swatch__chip" style="background:var(--c-${t})"></div>` +
          `<div class="swatch__meta"><b>${t}</b><code>${value}</code></div></div>`;
      }).join('');
    });
    document.querySelectorAll('[data-agents]').forEach((el) => {
      const style = getComputedStyle(document.documentElement);
      el.innerHTML = ['claude', 'codex', 'opencode', 'antigravity'].map((a) => {
        const value = style.getPropertyValue('--agent-' + a).trim();
        return `<div class="swatch"><div class="swatch__chip" style="background:var(--agent-${a})"></div>` +
          `<div class="swatch__meta"><b>${a}</b><code>${value}</code></div></div>`;
      }).join('');
    });
  }

  // Same stepping as PixelActivity (ui/widgets.slint): the 2x2 head advances every two ticks, clockwise.
  let phase = 0;
  const mod = (a, m) => ((a % m) + m) % m;
  function tickLoaders() {
    phase++;
    const t = phase % 8;
    const step = t < 2 ? 0 : t < 4 ? 1 : t < 6 ? 2 : 3;
    document.querySelectorAll('.dot-loader').forEach((el) => {
      for (let i = 0; i < 4; i++) {
        const pos = i === 2 ? 3 : i === 3 ? 2 : i;
        el.children[i].className = 'lv' + [3, 2, 1, 0][(step - pos + 4) % 4];
      }
    });
    // Earlier issue previews use an orbit column.
    document.querySelectorAll('.orbit-loader').forEach((el) => {
      const rows = el.children.length / 2;
      const len = 2 * rows;
      [...el.children].forEach((cell, i) => {
        const r = Math.floor(i / 2);
        const c = i % 2;
        const pos = c === 1 ? rows - 1 - r : rows + r;
        const first = 3 - mod(phase + len - pos, len);
        const second = 3 - mod(phase + rows + len - pos, len);
        cell.className = 'lv' + Math.max(0, first, second);
      });
    });
  }

  document.addEventListener('click', (e) => {
    const trigger = e.target.closest('[data-toggle]');
    if (trigger) {
      const target = document.querySelector(trigger.dataset.toggle);
      if (target) { e.preventDefault(); openPopover(target, target.hidden); }
    }
    document.querySelectorAll('[data-popover]:not([hidden])').forEach((pop) => {
      const owner = trigger && document.querySelector(trigger.dataset.toggle);
      if (owner === pop || pop.contains(e.target)) return;
      openPopover(pop, false);
    });
    const close = e.target.closest('[data-close]');
    if (close) { const pop = close.closest('[data-popover]'); if (pop) openPopover(pop, false); }

    // A button inside a header has its own action.
    const collapse = e.target.closest('button, a, [data-collapse-target]');
    if (collapse && collapse.dataset.collapseTarget) {
      const target = document.querySelector(collapse.dataset.collapseTarget);
      if (target) {
        target.hidden = !target.hidden;
        collapse.setAttribute('aria-expanded', String(!target.hidden));
      }
    }
    const expand = e.target.closest('[data-expand]');
    if (expand) {
      const box = expand.closest('.expandable');
      if (box) {
        const scroller = expand.closest('.transcript[data-scroll]');
        const top = scroller && expand.getBoundingClientRect().top;
        const open = !box.classList.contains('is-open');
        box.classList.toggle('is-open', open);
        expand.setAttribute('aria-expanded', String(open));
        if (scroller) scroller.scrollTop += expand.getBoundingClientRect().top - top;
      }
    }
    if (e.target.closest('[data-reset-settings]')) {
      Object.keys(AK.settings).forEach((key) => AK.set(key, AK.settings[key].def));
    }
  });

  document.addEventListener('DOMContentLoaded', () => {
    renderThemeDropdowns();
    AK.applyTheme();
    AK.init();
    renderPalettes();
    if (document.querySelector('.dot-loader, .orbit-loader')) {
      tickLoaders();
      setInterval(tickLoaders, 90);
    }
  });
})();

;
// Current app mock (ui/app.slint, ui/sidebar.slint, ui/chat.slint, ui/chat_transcript.slint, ui/chat.slint composer).
// Covers: thread selection, right panel tabs (Git Manager switch), Changes/History views, transcript
// selection and copy, dictation with its error banner, and the usage counter.
(() => {
  const AK = window.AK;
  if (!AK) return;

  function setDiffExpanded(file, open) {
    file.classList.toggle('is-open', open);
    file.querySelector('[data-expand]').setAttribute('aria-expanded', String(open));
  }

  function syncDiffTree(pane) {
    const tree = pane.querySelector('[data-diff-tree]').checked;
    const all = pane.querySelector('[data-diff-all]').checked;
    const folder = pane.querySelector('[data-preview-folder]');
    const expanded = folder.querySelector('button').getAttribute('aria-expanded') === 'true';
    const nested = pane.querySelector('[data-preview-nested]');
    folder.hidden = !tree;
    nested.hidden = tree && !expanded;
    nested.classList.toggle('is-nested', tree);
    const hidden = pane.querySelector('[data-diff-hidden]');
    hidden.disabled = !all;
    pane.querySelectorAll('[data-diff-unchanged]').forEach((file) => {
      file.hidden = !all || (file.hasAttribute('data-hidden-file') && !hidden.checked);
    });
    pane.classList.toggle('is-showing-all', all);
  }

  function initFileContext(pane) {
    const menu = pane.querySelector('[data-file-context-menu]');
    const entries = Array.from(menu.querySelectorAll('[data-file-context-action]'));
    let activeHeader;
    let activeActions = [];

    function close(restoreFocus = false) {
      if (!activeHeader) return;
      menu.hidden = true;
      activeHeader.classList.remove('is-context-target');
      if (restoreFocus) activeHeader.focus();
      activeHeader = undefined;
    }

    function open(event, header, x, y) {
      event.preventDefault();
      close();
      activeHeader = header;
      header.classList.add('is-context-target');
      const { fileContextTarget } = header.dataset;
      const directory = fileContextTarget === 'directory';
      menu.setAttribute('aria-label', directory ? 'Folder actions' : 'File actions');
      for (const entry of entries) {
        const type = entry.dataset.fileContextAction;
        entry.hidden = directory ? type !== 'directory' : type !== 'file' && !(fileContextTarget === 'runnable' && type === 'run');
      }
      activeActions = Array.from(menu.querySelectorAll('button:not([hidden])'));
      menu.hidden = false;
      menu.style.left = `${Math.max(4, Math.min(x, innerWidth - menu.offsetWidth - 4))}px`;
      menu.style.top = `${Math.max(4, Math.min(y, innerHeight - menu.offsetHeight - 4))}px`;
      activeActions[0].focus();
    }

    pane.addEventListener('contextmenu', event => {
      const header = event.target.closest('[data-file-context-target]');
      if (header) open(event, header, event.clientX, event.clientY);
    });
    pane.addEventListener('keydown', event => {
      const header = event.target.closest('[data-file-context-target]');
      if (!header || (event.key !== 'ContextMenu' && !(event.shiftKey && event.key === 'F10'))) return;
      const rect = header.getBoundingClientRect();
      open(event, header, rect.left + 12, rect.bottom);
    });
    menu.addEventListener('keydown', event => {
      if (event.key === 'Escape' || event.key === 'Tab') {
        if (event.key === 'Escape') event.preventDefault();
        close(true);
      } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
        event.preventDefault();
        const index = activeActions.indexOf(document.activeElement);
        const step = event.key === 'ArrowDown' ? 1 : -1;
        activeActions[(index + step + activeActions.length) % activeActions.length].focus();
      }
    });
    menu.querySelectorAll('button').forEach(button => button.addEventListener('click', () => close(true)));
    document.addEventListener('pointerdown', event => { if (!menu.contains(event.target)) close(); });
    window.addEventListener('resize', () => close());
  }

  function selectThread(row) {
    const app = row.closest('.app');
    if (!app) return;
    app.querySelectorAll('.sb-row').forEach((r) => r.classList.toggle('is-selected', r === row));
    const head = app.querySelector('.chat-head');
    head.querySelector('.chat-head__title').textContent = row.dataset.title;
    head.querySelector('.chat-head__path span').textContent = row.dataset.path;
    const provider = row.querySelector('.provider-icon').cloneNode(true);
    provider.classList.add('chat-head__provider');
    provider.title = row.dataset.agent;
    provider.setAttribute('aria-label', row.dataset.agent);
    head.querySelector('.chat-head__provider').replaceWith(provider);
  }

  // Details of the chat or project under the pointer (ui/sidebar.slint, SidebarTip).
  const STATE_CLASS = { 'Running…': 'is-run', 'Stopping…': 'is-warn', 'Needs approval': 'is-warn', 'Waiting for a decision': 'is-decision', Failed: 'is-fail', Disconnected: 'is-fail' };
  let tip = null;
  let tipOwner = null;
  let tipTimer = 0;
  let tipPoint = [0, 0];
  function hideTip() {
    clearTimeout(tipTimer);
    if (tip) tip.remove();
    tip = null;
  }
  function showTip(owner) {
    const { title, state, agent, path } = owner.dataset;
    tip = document.createElement('div');
    tip.className = 'sb-tip is-floating';
    const head = tip.appendChild(document.createElement('div'));
    head.className = 'sb-tip__title';
    head.textContent = title;
    [['Status', state], ['Agent', agent], ['Folder', path]].filter(([, value]) => value).forEach(([label, value]) => {
      const line = tip.appendChild(document.createElement('div'));
      line.className = 'sb-tip__line';
      line.appendChild(document.createElement('span')).textContent = label;
      const text = line.appendChild(document.createElement('span'));
      text.textContent = value;
      if (label === 'Status') text.className = STATE_CLASS[value] || 'is-muted';
    });
    document.body.appendChild(tip);
    tip.style.left = `${Math.min(tipPoint[0], innerWidth - tip.offsetWidth)}px`;
    tip.style.top = `${Math.min(tipPoint[1] + 8, innerHeight - tip.offsetHeight)}px`;
  }
  document.addEventListener('pointermove', (e) => {
    tipPoint = [e.clientX, e.clientY];
    const owner = e.target.closest('.sb-group__actions') ? null : e.target.closest('.sb-row[data-title], .sb-group[data-title]');
    if (owner === tipOwner) return;
    tipOwner = owner;
    hideTip();
    if (owner) tipTimer = setTimeout(() => showTip(owner), 500);
  });

  // Git pane: Changes | History.
  function setView(root, view) {
    root.querySelectorAll('[data-view]').forEach((b) => b.classList.toggle('is-active', b.dataset.view === view));
    root.querySelectorAll('[data-view-pane]').forEach((p) => { p.hidden = p.dataset.viewPane !== view; });
    const label = root.querySelector('[data-view-label]');
    if (label) label.textContent = view === 'history' ? 'Commit graph' : 'Working tree';
  }

  // Transcript selection (ui/chat.slint select-controls, ui/chat_transcript.slint per-message Check).
  function initTranscript(wrap) {
    const pickedCount = () => wrap.querySelectorAll('.msg-check[aria-checked="true"]').length;
    const sync = () => {
      const n = pickedCount();
      wrap.classList.toggle('has-picked', n > 0);
      wrap.querySelectorAll('.msg-row').forEach((row) => {
        row.classList.toggle('is-picked', row.querySelector('.msg-check').getAttribute('aria-checked') === 'true');
      });
    };
    const setMode = (on) => {
      wrap.classList.toggle('is-select', on);
      if (!on) {
        wrap.querySelectorAll('.msg-check').forEach((c) => c.setAttribute('aria-checked', 'false'));
      }
      sync();
    };
    const confirm = (btn, text) => {
      const label = btn.getAttribute('aria-label');
      btn.classList.add('is-confirm');
      btn.setAttribute('aria-label', text);
      btn.dataset.tipKept = btn.getAttribute('data-tip');
      btn.setAttribute('data-tip', text);
      setTimeout(() => {
        btn.classList.remove('is-confirm');
        btn.setAttribute('aria-label', label);
        btn.setAttribute('data-tip', btn.dataset.tipKept);
      }, 1200);
    };
    wrap.querySelector('[data-sel-start]').addEventListener('click', () => setMode(true));
    wrap.querySelector('[data-sel-cancel]').addEventListener('click', () => setMode(false));
    wrap.querySelector('[data-sel-copy-chat]').addEventListener('click', (e) => confirm(e.currentTarget, 'Copied'));
    wrap.querySelector('[data-sel-copy]').addEventListener('click', (e) => confirm(e.currentTarget, 'Copied'));
    wrap.querySelector('[data-sel-quote]').addEventListener('click', () => setMode(false));
    wrap.querySelectorAll('.msg-check').forEach((box) => box.addEventListener('click', () => {
      box.setAttribute('aria-checked', String(box.getAttribute('aria-checked') !== 'true'));
      sync();
    }));
    wrap.querySelector('[data-scroll-bottom]').addEventListener('click', () => {
      const scroller = wrap.querySelector('[data-scroll]');
      scroller.scrollTop = scroller.scrollHeight;
    });
    document.addEventListener('keydown', (e) => {
      if (e.key === 'Escape' && wrap.classList.contains('is-select')) setMode(false);
    });
  }

  // Dictation (ui/chat.slint voice-state): mic -> recording pill with elapsed time -> stop.
  // Stop with no speech shows the composer error banner, as in the app.
  function initDictation(composer) {
    const mic = composer.querySelector('[data-mic]');
    const rec = composer.querySelector('[data-rec]');
    const time = composer.querySelector('[data-rec-time]');
    const error = composer.querySelector('[data-voice-error]');
    let timer = null;
    let errorTimer = null;
    let seconds = 0;
    const fmt = (s) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
    const dismissError = () => {
      clearTimeout(errorTimer);
      errorTimer = null;
      error.hidden = true;
    };
    const stop = (fail) => {
      clearInterval(timer);
      timer = null;
      rec.hidden = true;
      mic.hidden = false;
      if (fail) {
        error.hidden = false;
        errorTimer = setTimeout(dismissError, 5000);
      }
    };
    mic.addEventListener('click', () => {
      dismissError();
      seconds = 0;
      time.textContent = fmt(seconds);
      rec.hidden = false;
      mic.hidden = true;
      timer = setInterval(() => { seconds += 1; time.textContent = fmt(seconds); }, 1000);
    });
    rec.addEventListener('click', () => stop(true));
    composer.querySelector('[data-close-voice-error]').addEventListener('click', dismissError);
    document.addEventListener('keydown', (e) => {
      if (e.key === 'Escape' && timer) stop(false);
    });
  }

  document.addEventListener('click', (e) => {
    const row = e.target.closest('.sb-row[data-thread]');
    if (row && !e.target.closest('.sb-actions')) selectThread(row);
    const toggle = e.target.closest('[data-panel-toggle]');
    if (toggle) {
      const app = toggle.closest('.app');
      app.classList.toggle('is-right-hidden');
      toggle.classList.toggle('is-active', !app.classList.contains('is-right-hidden'));
    }
    const sidebarToggle = e.target.closest('[data-sidebar-toggle]');
    if (sidebarToggle) {
      const app = sidebarToggle.closest('.app');
      app.classList.toggle('is-left-hidden');
      sidebarToggle.classList.toggle('is-active', !app.classList.contains('is-left-hidden'));
    }
    const expand = e.target.closest('[data-diff-expand]');
    if (expand) {
      const open = expand.dataset.diffExpand === 'true';
      const pane = expand.closest('.diff-pane');
      pane.querySelector('[data-toggle-folder]').setAttribute('aria-expanded', String(open));
      pane.querySelectorAll('.diff-file').forEach((file) => setDiffExpanded(file, open));
      syncDiffTree(pane);
    }
    const folder = e.target.closest('[data-toggle-folder]');
    if (folder) {
      folder.setAttribute('aria-expanded', String(folder.getAttribute('aria-expanded') !== 'true'));
      syncDiffTree(folder.closest('.diff-pane'));
    }
    const link = e.target.closest('[data-preview-file-link]');
    if (link) {
      e.preventDefault();
      const app = link.closest('.app');
      app.classList.remove('is-right-hidden');
      app.querySelector('[data-tab="diff"]').click();
      const target = document.querySelector(link.hash);
      const pane = target.closest('.diff-pane');
      pane.querySelector('[data-toggle-folder]').setAttribute('aria-expanded', 'true');
      syncDiffTree(pane);
      setDiffExpanded(target.closest('.diff-file'), true);
      target.classList.add('is-linked-line');
      target.scrollIntoView?.({ block: 'center' });
    }
    const view = e.target.closest('[data-view-tabs] [data-view]');
    if (view) setView(view.closest('[data-view-tabs]').parentElement, view.dataset.view);
  });

  document.addEventListener('change', (event) => {
    if (event.target.matches('[data-diff-tree], [data-diff-all], [data-diff-hidden]')) syncDiffTree(event.target.closest('.diff-pane'));
  });

  document.addEventListener('input', (event) => {
    if (!event.target.matches('[data-composer-draft]')) return;
    const action = event.target.closest('.composer').querySelector('[data-composer-action]');
    const hasDraft = event.target.value.length > 0;
    action.querySelector('[data-composer-stop]').hidden = hasDraft;
    action.querySelector('[data-composer-queue]').hidden = !hasDraft;
    action.setAttribute('aria-label', hasDraft ? 'Queue message' : 'Stop current chat');
  });

  document.addEventListener('DOMContentLoaded', () => {
    document.querySelectorAll('[data-view-tabs]').forEach((tabs) => setView(tabs.parentElement, 'changes'));
    document.querySelectorAll('[data-transcript]').forEach(initTranscript);
    document.querySelectorAll('.composer-area').forEach(initDictation);
    document.querySelectorAll('[data-file-context]').forEach(initFileContext);
  });
})();

;
// Settings mocks (ui/settings.slint): voice download and provider add row.
(() => {
  const AK = window.AK;
  if (!AK) return;

  document.addEventListener('click', (e) => {
    const download = e.target.closest('[data-download]');
    if (download) {
      const card = download.closest('.card');
      const status = card.querySelector('[data-status]');
      download.disabled = true;
      status.className = 'badge badge--warn';
      status.textContent = 'Downloading…';
      setTimeout(() => {
        status.className = 'badge badge--ok';
        status.textContent = 'Ready';
        download.textContent = 'Downloaded';
      }, 1200);
    }
    const save = e.target.closest('[data-save-key]');
    if (save) {
      const note = save.closest('.card').querySelector('[data-key-note]');
      if (note) note.textContent = 'Key saved to the Secret Service.';
    }
    const addProvider = e.target.closest('[data-add-provider]');
    if (addProvider) {
      const row = document.getElementById('add-provider-row');
      const open = row.hidden;
      row.hidden = !open;
      addProvider.lastChild.textContent = open ? addProvider.dataset.labelClose : addProvider.dataset.labelOpen;
    }
  });
})();

;
(() => {
  function initPermissionPresets(root) {
    const find = (name) => root.querySelector(`[data-preset-${name}]`);
    const select = find('select');
    const form = find('editor');
    const nameInput = form.querySelector('input');
    const message = find('message');
    const file = find('file');
    const controls = ['apply', 'edit', 'delete'].map(find);
    const states = { default: 'Use chat default', ask: 'Ask', block: 'Blocked' };
    const key = (name) => name.trim().toLowerCase();
    const presets = window.AK.store.get('permission-presets', [
      { name: 'No new subagents', rules: { 'threads.read': 'ask', 'subagents.create': 'block' } },
      { name: 'Ask before acting', rules: {
        'threads.list': 'ask', 'threads.read': 'ask', 'diff.get': 'ask', 'subagents.create': 'ask',
      } },
    ]);
    let activeRules = {};
    let editingIndex = null;
    const rows = [...root.querySelectorAll('[data-preset-rule]')].map((row) => {
      const badge = row.querySelector('.badge');
      const rule = document.createElement('select');
      rule.className = 'input';
      rule.setAttribute('aria-label', row.querySelector('.row-list__main span').textContent);
      for (const [value, label] of Object.entries(states)) rule.add(new Option(label, value));
      rule.hidden = true;
      row.append(rule);
      return { id: row.dataset.presetRule, defaultStatus: row.dataset.defaultStatus, badge, rule };
    });

    function render(selected = '') {
      select.replaceChildren(new Option('Choose a preset', ''));
      presets.forEach(({ name }, index) => select.add(new Option(name, String(index))));
      select.add(new Option('New preset…', 'new'));
      select.value = String(selected);
      controls.forEach((button) => { button.disabled = !select.value || select.value === 'new' || !form.hidden; });
      select.disabled = !form.hidden;
      find('import').disabled = !form.hidden;
      for (const { id, defaultStatus, badge, rule } of rows) {
        const state = activeRules[id] || 'default';
        const label = state === 'default' ? defaultStatus : states[state];
        badge.textContent = label;
        badge.classList.toggle('badge--ok', label === 'Allowed');
        badge.classList.toggle('badge--warn', label === 'Ask');
        badge.classList.toggle('badge--danger', label === 'Blocked');
        badge.hidden = !form.hidden;
        rule.hidden = form.hidden;
      }
    }

    function startEditing(index, rules) {
      editingIndex = index;
      form.hidden = false;
      nameInput.value = presets[index]?.name || '';
      nameInput.setCustomValidity('');
      rows.forEach(({ id, rule }) => { rule.value = rules[id] || 'default'; });
      root.querySelectorAll('details').forEach((section) => { section.open = true; });
      render(select.value);
      nameInput.focus();
    }

    function saveList() {
      window.AK.store.set('permission-presets', presets);
    }

    select.addEventListener('change', () => {
      if (select.value === 'new') startEditing(presets.length, activeRules);
      else render(select.value);
    });
    find('apply').addEventListener('click', () => {
      const chosen = presets[Number(select.value)];
      activeRules = { ...chosen.rules };
      message.textContent = `${chosen.name} applied to App review.`;
      render(select.value);
    });
    find('edit').addEventListener('click', () => {
      const index = Number(select.value);
      startEditing(index, presets[index].rules);
    });
    find('delete').addEventListener('click', () => {
      const index = Number(select.value);
      const { name } = presets[index];
      if (!window.confirm(`Delete “${name}” from the shared presets?`)) return;
      presets.splice(index, 1);
      saveList();
      render();
      message.textContent = `${name} deleted.`;
      select.focus();
    });
    nameInput.addEventListener('input', () => nameInput.setCustomValidity(''));
    form.addEventListener('submit', (event) => {
      event.preventDefault();
      const name = nameInput.value.trim();
      if (!name || presets.some((preset, index) => index !== editingIndex && key(preset.name) === key(name))) {
        nameInput.setCustomValidity(name ? 'A preset with this name already exists.' : 'Enter a preset name.');
        nameInput.reportValidity();
        return;
      }
      const rules = { ...presets[editingIndex]?.rules, ...Object.fromEntries(rows.map(({ id, rule }) => [id, rule.value])) };
      presets[editingIndex] = { name, rules };
      saveList();
      form.hidden = true;
      render(editingIndex);
      message.textContent = `${name} saved.`;
      select.focus();
    });
    find('cancel').addEventListener('click', () => {
      form.hidden = true;
      render(select.value === 'new' ? '' : select.value);
      select.focus();
    });

    find('export').addEventListener('click', () => {
      const blob = new Blob([JSON.stringify({ version: 1, presets }, null, 2) + '\n'], { type: 'application/json' });
      const link = document.createElement('a');
      link.href = URL.createObjectURL(blob);
      link.download = 'permission-presets.json';
      link.click();
      setTimeout(() => URL.revokeObjectURL(link.href), 1000);
    });
    find('import').addEventListener('click', () => file.click());
    file.addEventListener('change', () => {
      const chosen = file.files[0];
      if (!chosen) return;
      file.value = '';
      const reader = new FileReader();
      const showError = () => { message.textContent = 'Could not import presets. Choose a valid permission-presets.json file.'; };
      reader.addEventListener('error', showError);
      reader.addEventListener('load', () => {
        let data;
        try { data = JSON.parse(reader.result); } catch { showError(); return; }
        const valid = ({ name, rules } = {}) => typeof name === 'string' && key(name) && name.length <= 80
          && rules && typeof rules === 'object' && !Array.isArray(rules)
          && Object.entries(rules).every(([op, state]) => /^[a-z][a-z_.]*\.[a-z][a-z_.]*$/.test(op) && Object.hasOwn(states, state));
        if (data?.version !== 1 || !Array.isArray(data.presets)
            || !data.presets.every((item) => item && valid(item))) {
          showError();
          return;
        }
        const names = new Set(presets.map(({ name }) => key(name)));
        let imported = 0;
        for (const { name, rules } of data.presets) {
          if (names.has(key(name))) continue;
          names.add(key(name));
          presets.push({ name: name.trim(), rules });
          imported++;
        }
        saveList();
        render(select.value);
        const skipped = data.presets.length - imported;
        message.textContent = `Imported ${imported}. Skipped ${skipped} with names already in use.`;
      });
      reader.readAsText(chosen);
    });
    render();
  }

  document.addEventListener('DOMContentLoaded', () => {
    document.querySelectorAll('[data-permission-presets]').forEach(initPermissionPresets);
  });
})();
