customElements.define('model-picker', class extends HTMLElement {
  connectedCallback() {
    if (this.initialized) return;
    const input = this.querySelector('input');
    if (!input) return;
    this.initialized = true;
    const provider = document.getElementById(this.dataset.providerSelect);
    const list = this.querySelector('[role="listbox"]');
    const prototype = this.querySelector('template').content.firstElementChild;
    const status = this.querySelector('[data-model-status]');
    const refresh = this.querySelector('[data-model-refresh]');
    const known = this.querySelector('datalist');
    const initialProvider = provider.value;
    const initialModel = input.value;
    const read = options => Array.from(options, option => ({
      id: option.value, label: option.label, context: option.dataset.context,
    }));
    let models = read(known.options);
    let catalogNote = '';
    let matches, index, query = '', saved = input.value, sequence = 0, requested = false;

    function highlight(next) {
      if (index >= 0) list.children[index].setAttribute('aria-selected', 'false');
      index = next;
      if (index < 0) {
        input.removeAttribute('aria-activedescendant');
      } else {
        const option = list.children[index];
        option.setAttribute('aria-selected', 'true');
        input.setAttribute('aria-activedescendant', option.id);
        option.scrollIntoView({ block: 'nearest' });
      }
    }

    function show() {
      const words = query.toLowerCase().trim().split(/\s+/);
      const results = models.filter(model => words.every(word =>
        `${model.id} ${model.label}`.toLowerCase().includes(word)));
      matches = results.slice(0, 250);
      index = -1;
      const options = matches.map((model, i) => {
        const option = prototype.cloneNode();
        option.id = `${list.id}-${i}`;
        option.dataset.index = i;
        option.setAttribute('aria-selected', 'false');
        option.textContent = [model.id, model.label !== model.id && model.label, model.context].filter(Boolean).join(' · ');
        return option;
      });
      list.replaceChildren(...options);
      list.hidden = matches.length === 0;
      input.setAttribute('aria-expanded', String(!list.hidden));
      input.removeAttribute('aria-activedescendant');
      if (query && matches.length === 0) {
        status.textContent = 'No match. You can still use this model ID.';
      } else if (results.length > matches.length) {
        status.textContent = `Showing ${matches.length} of ${results.length} matches. Type to narrow.`;
      } else {
        status.textContent = catalogNote;
      }
    }

    function close({ accept = true, keepStatus = false } = {}) {
      if (accept) saved = input.value.trim();
      input.value = saved;
      list.hidden = true;
      input.setAttribute('aria-expanded', 'false');
      input.removeAttribute('aria-activedescendant');
      query = '';
      if (!keepStatus) status.textContent = catalogNote;
    }

    async function load(reload = false) {
      const active = provider.value;
      if (!active || active === 'none') return;
      requested = true;
      const request = ++sequence;
      catalogNote = 'Loading model list…';
      status.textContent = catalogNote;
      refresh.disabled = true;
      try {
        const response = await fetch(`/settings/models/${encodeURIComponent(active)}${reload ? '?refresh=1' : ''}`);
        if (!response.ok) throw new Error();
        const catalog = new DOMParser().parseFromString(await response.text(), 'text/html').querySelector('datalist');
        if (!catalog) throw new Error();
        if (request !== sequence) return;
        models = read(catalog.options);
        catalogNote = catalog.dataset.note || `${models.length} ${models.length === 1 ? 'model' : 'models'} available.`;
      } catch {
        if (request !== sequence) return;
        catalogNote = 'Model list unavailable. Enter a model ID to continue.';
      }
      refresh.disabled = false;
      status.textContent = catalogNote;
      if (document.activeElement === input) show();
    }

    input.removeAttribute('list');
    input.setAttribute('role', 'combobox');
    input.setAttribute('aria-autocomplete', 'list');
    input.setAttribute('aria-controls', list.id);
    input.setAttribute('aria-expanded', 'false');
    status.hidden = false;
    refresh.hidden = false;
    refresh.setAttribute('aria-label', `Refresh ${input.labels[0].textContent.toLowerCase()} list`);
    input.addEventListener('focus', () => {
      saved = input.value;
      input.select();
      show();
      if (!requested) load();
    });
    // A different status height on blur can move Save before the click lands.
    input.addEventListener('blur', () => close({ keepStatus: true }));
    input.addEventListener('input', () => {
      query = input.value;
      show();
    });
    input.addEventListener('keydown', event => {
      if (event.isComposing) return;
      if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
        event.preventDefault();
        if (list.hidden) show();
        if (!matches.length) return;
        highlight(event.key === 'ArrowDown' ? Math.min(index + 1, matches.length - 1)
          : (index < 0 ? matches.length - 1 : Math.max(index - 1, 0)));
      } else if (event.key === 'Escape') {
        close({ accept: false });
      } else if (event.key === 'Enter') {
        event.preventDefault();
        if (!list.hidden && index >= 0) input.value = matches[index].id;
        close();
      }
    });
    list.addEventListener('mousedown', event => event.preventDefault());
    list.addEventListener('click', event => {
      const option = event.target.closest('[role="option"]');
      if (option) {
        input.value = matches[Number(option.dataset.index)].id;
        close();
      }
    });
    refresh.addEventListener('click', () => {
      load(true);
      input.focus();
    });
    this.addEventListener('ollama-models-changed', () => {
      if (provider.value === 'ollama') load(true);
    });
    provider.addEventListener('change', () => {
      sequence++;
      requested = false;
      models = provider.value === initialProvider ? read(known.options) : [];
      catalogNote = '';
      refresh.disabled = false;
      saved = provider.value === initialProvider ? initialModel : provider.selectedOptions[0]?.dataset.default || '';
      close({ accept: false });
    });
  }
});

function syncForms(root) {
  const readiness = new Map(Array.from(root.querySelectorAll('[data-provider-key]'), row =>
    [row.dataset.providerKey, row.dataset.present === 'true']));
  const ready = option => readiness.get(option.value) ?? (option.dataset.ready !== 'false');
  for (const select of root.querySelectorAll('#notes-provider, #fallback-provider, #stt-provider')) {
    for (const option of select.options) {
      if (readiness.has(option.value)) {
        const { label, unavailableLabel = `${label} (not configured)` } = option.dataset;
        option.textContent = ready(option) ? label : unavailableLabel;
      }
    }
  }
  for (const form of root.querySelectorAll('[data-stt-form]')) {
    for (const row of form.querySelectorAll('[data-stt-model]')) {
      row.hidden = row.dataset.sttModel !== form.elements.sttProvider.value;
      row.querySelector('select').disabled = row.hidden;
    }
  }
  for (const form of root.querySelectorAll('[data-notes-form]')) {
    const provider = form.elements.provider.selectedOptions[0];
    const primary = provider.value;
    const warning = form.querySelector('[data-provider-warning]');
    warning.hidden = ready(provider);
    if (!warning.hidden) {
      warning.querySelector('[data-provider-message]').textContent = `${provider.dataset.label} is not configured.`;
    }
    const fallback = form.elements.fallbackProvider;
    if (fallback.value === primary) {
      fallback.value = 'none';
      fallback.dispatchEvent(new Event('change'));
    }
    for (const option of fallback.options) {
      option.hidden = !ready(option) && !option.selected;
      option.disabled = option.hidden || option.value === primary;
    }
    form.querySelector('[data-fallback-model]').hidden = fallback.value === 'none';
  }
  for (const button of root.querySelectorAll('[data-secret-toggle]')) button.hidden = false;
  // Each custom command form shows only the field its "Who answers" choice uses.
  for (const form of root.querySelectorAll('[data-command-form]')) {
    const kind = form.elements.kind.value;
    for (const field of form.querySelectorAll('[data-kind-field]')) field.hidden = field.dataset.kindField !== kind;
  }
}

const tabs = document.querySelector('[data-settings-tabs]');
const currentTab = tabs?.querySelector('[aria-current="page"]');
if (currentTab) document.fonts.ready.then(() => {
  if (tabs.scrollWidth <= tabs.clientWidth) return;
  const overflow = currentTab.getBoundingClientRect().right - tabs.getBoundingClientRect().right;
  if (overflow > 0) tabs.scrollLeft += Math.ceil(overflow);
});
syncForms(document);
document.addEventListener('htmx:after:swap', () => syncForms(document));
document.addEventListener('ollama-models-changed', () => {
  for (const picker of document.querySelectorAll('#notes model-picker')) {
    picker.dispatchEvent(new Event('ollama-models-changed'));
  }
});
document.addEventListener('change', event => {
  if (event.target.matches('#notes-provider, #fallback-provider, #stt-provider, [data-command-form] [name=kind]')) syncForms(document);
});
document.addEventListener('click', event => {
  const toggle = event.target.closest('[data-secret-toggle]');
  if (!toggle) return;
  const input = document.getElementById(toggle.dataset.secretToggle);
  const reveal = input.type === 'password';
  input.type = reveal ? 'text' : 'password';
  toggle.querySelector('[data-secret-action]').textContent = reveal ? 'Hide' : 'Show';
});
document.addEventListener('toggle', event => {
  if (!event.target.matches('details') || event.target.open) return;
  for (const toggle of event.target.querySelectorAll('[data-secret-toggle]')) {
    const input = document.getElementById(toggle.dataset.secretToggle);
    input.type = 'password';
    input.value = '';
    toggle.querySelector('[data-secret-action]').textContent = 'Show';
  }
}, true);
