(() => {
  'use strict';
  const select = document.getElementById('webColorMode');
  if (!select) return;
  const params = new URL(location.href).searchParams;
  const decode = value => {
    const normalized = value.replace(/-/g, '+').replace(/_/g, '/');
    return JSON.parse(atob(normalized));
  };
  const encode = tone => btoa(JSON.stringify(tone))
    .replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/g, '');
  const load = () => {
    try {
      return params.has('tone') ? decode(params.get('tone')) : decode(document.body.dataset.tone);
    } catch (_) {
      return null;
    }
  };
  const tone = load();
  if (tone && typeof tone.colorMode === 'string') select.value = tone.colorMode;
  select.addEventListener('change', () => {
    const current = load();
    if (!current) return;
    current.colorMode = select.value;
    const url = new URL(location.href);
    url.searchParams.set('tone', encode(current));
    location.href = url;
  });
})();
