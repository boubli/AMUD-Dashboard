/** Integration setup wizard helpers (v1.8.0). */
(function () {
  async function testIntegration(integrationType, url, apiKey) {
    const form = new FormData();
    form.append('integration_type', integrationType || '');
    form.append('url', url || '');
    form.append('api_key', apiKey || '');
    const res = await fetch('/api/integrations/test', {
      method: 'POST',
      headers: typeof amudCsrfHeaders === 'function' ? amudCsrfHeaders() : {},
      body: form,
    });
    const data = await res.json().catch(() => ({}));
    return { ok: res.ok, data };
  }

  async function loadCustomApiTemplates() {
    const res = await fetch('/api/integrations/custom-api/templates');
    if (!res.ok) return [];
    const data = await res.json().catch(() => ({}));
    return data.templates || [];
  }

  function templateToApiKey(template) {
    const fields = {};
    (template.fields || []).forEach(function (field) {
      if (field && field.label && field.path) {
        fields[field.label] = field.path;
      }
    });
    return JSON.stringify({
      url: template.url || '',
      method: template.method || 'GET',
      fields: fields,
    });
  }

  function fillPresetSelects(templates) {
    document.querySelectorAll('[data-custom-api-preset]').forEach(function (select) {
      const previous = select.value;
      while (select.options.length > 1) {
        select.remove(1);
      }
      templates.forEach(function (template) {
        const option = document.createElement('option');
        option.value = template.id;
        option.textContent = template.name;
        select.appendChild(option);
      });
      if (previous && templates.some(function (t) { return t.id === previous; })) {
        select.value = previous;
      } else {
        select.selectedIndex = 0;
      }
    });
  }

  async function ensureCustomApiTemplates() {
    if (!Array.isArray(window.amudCustomApiTemplates)) {
      window.amudCustomApiTemplates = await loadCustomApiTemplates();
    }
    fillPresetSelects(window.amudCustomApiTemplates);
    return window.amudCustomApiTemplates;
  }

  function applyCustomApiPreset(app, templateId) {
    if (!app || !templateId) return;
    const templates = window.amudCustomApiTemplates || [];
    const template = templates.find(function (item) {
      return item.id === templateId;
    });
    if (!template) return;
    app.api_key = templateToApiKey(template);
  }

  window.amudIntegrationWizard = {
    testIntegration: testIntegration,
    loadCustomApiTemplates: loadCustomApiTemplates,
    ensureCustomApiTemplates: ensureCustomApiTemplates,
    applyCustomApiPreset: applyCustomApiPreset,
    templateToApiKey: templateToApiKey,
  };
  window.amudApplyCustomApiPreset = applyCustomApiPreset;
  window.amudEnsureCustomApiTemplates = ensureCustomApiTemplates;
})();
